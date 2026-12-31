"""failures.py <plan> <output>: runs each job list of the plan in a new Chrome, and records what the renderer process does.

A run has a name, flags for Chrome, the way to the next page (navigate or reload) and its pages. A run stops at the first page that fails.
"""
import http.server, json, os, queue, re, shutil, signal, subprocess, sys, tempfile, threading, time
from pathlib import Path

HERE = Path(__file__).resolve().parent
CHROME = os.environ.get("CHROME", "google-chrome")
FLAGS = ["--headless=new", "--no-first-run", "--disable-extensions", "--disable-sync", "--disable-background-networking",
         "--disable-component-update", "--enable-logging=stderr", "--js-flags=--stack-trace-limit=40"]
events, pages, nexts = queue.Queue(), [], []


class Handler(http.server.SimpleHTTPRequestHandler):
    extensions_map = {".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm"}

    def __init__(self, *args):
        super().__init__(*args, directory=HERE / "site")

    def end_headers(self):
        self.send_header("Cross-Origin-Opener-Policy", "same-origin")
        self.send_header("Cross-Origin-Embedder-Policy", "require-corp")
        super().end_headers()

    def do_POST(self):
        data = json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0)) or "null")
        reply = {}
        if self.path == "/job":
            reply = pages.pop(0)
        if self.path == "/done":
            reply = dict(next=nexts[0] if pages and data["end"] == "finished" else None)
        events.put((self.path, data))
        body = json.dumps(reply).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


def renderers():
    """The data, the resident memory, the CPU time and the threads of each renderer process."""
    found = {}
    for path in Path("/proc").glob("[0-9]*"):
        try:
            if b"--type=renderer" not in (path / "cmdline").read_bytes():
                continue
            status = dict(re.findall(r"^(\w+):\s+(\S+)", (path / "status").read_text(), re.M))
            fields = (path / "stat").read_text().rsplit(")", 1)[1].split()
            if "VmData" in status:
                limit = re.search(r"Max data size\s+(\S+)", (path / "limits").read_text())[1]
                found[int(path.name)] = dict(data=int(status["VmData"]) >> 10, resident=int(status["VmRSS"]) >> 10, state=fields[0],
                                             cpu=(int(fields[11]) + int(fields[12])) / 100, threads=int(status["Threads"]),
                                             limit=limit if limit == "unlimited" else int(limit) >> 20)
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            pass
    return found


def free():
    return int(re.search(r"MemAvailable:\s+(\d+)", Path("/proc/meminfo").read_text())[1]) >> 10


def threads(pid):
    """What each thread of a renderer does that did not reply: its name, state, CPU time in 5 s and system call."""
    def read():
        found = {}
        for task in Path(f"/proc/{pid}/task").glob("*"):
            fields = (task / "stat").read_text().rsplit(")", 1)[1].split()
            found[task.name] = ((task / "comm").read_text().strip(), fields[0], int(fields[11]) + int(fields[12]))
        return found
    first = read()
    time.sleep(5)
    return [(name, state, ticks - first.get(id, (0, 0, ticks))[2]) for id, (name, state, ticks) in read().items()]


def run(port, name, flags, way, jobs):
    while not events.empty():
        events.get()
    pages[:], nexts[:] = list(jobs), [way]
    profile = Path(tempfile.mkdtemp(prefix="failures-"))
    done, solved, samples, main, gone = [], [], [], None, None
    out = dict(name=name, pages=done, threads=None)
    kernel = int(time.monotonic())
    with open(profile / "log", "w") as log:
        chrome = subprocess.Popen([CHROME, *FLAGS, *flags, f"--user-data-dir={profile}", f"http://127.0.0.1:{port}/"],
                                  stdout=log, stderr=log, start_new_session=True)
    try:
        job, last = jobs[0], time.monotonic()
        while len(done) < len(jobs):
            now = renderers()
            if now:
                # The page with the solver has the most threads.
                main = max(now, key=lambda pid: (now[pid]["cpu"], now[pid]["threads"]))
                samples.append(dict(pid=main, renderers=len(now), free=free(), **now[main]))
            try:
                path, data = events.get(timeout=0.2)
                last = time.monotonic()
            except queue.Empty:
                waited = time.monotonic() - last
                known = {sample["pid"] for sample in samples if sample["cpu"] > 0.5}
                if known and not known & set(now):
                    gone = gone or time.monotonic()
                    if time.monotonic() - gone > 5:
                        # Another renderer, without a page, is still there.
                        done.append(dict(end="renderer is gone", solved=solved, before=[x for x in samples if x["pid"] in known][-12:]))
                        break
                elif waited > job["limit"] + job["wait"] + 60:
                    out["threads"] = threads(main) if main in now else None
                    done.append(dict(end="no reply, renderer is alive" if main in now else "no reply, no renderer", solved=solved, before=samples[-12:]))
                    break
                continue
            if path == "/solved":
                solved.append(data)
            if path == "/done":
                most = max(samples, key=lambda sample: sample["data"], default=None)
                done.append(dict(end=data["end"], solved=solved, most=most))
                solved, samples = [], samples[-1:]
                if data["end"] != "finished" or len(done) == len(jobs):
                    break
                job = jobs[len(done)]
        text = (profile / "log").read_text(errors="replace")
        out["failed_allocations"] = re.findall(r"ALLOCATION FAILED.*?(?=\n\[\d+:|\Z)", text, re.S)[:4]
        if done[-1]["end"] != "finished":
            out["log"] = [line for line in text.splitlines() if "deprecated parameters" not in line and "crashpad" not in line][-60:]
            out["crash_reporter"] = "crashpad" in text
            messages = subprocess.run(["sudo", "dmesg"], capture_output=True, text=True).stdout.splitlines()
            stamp = lambda line: float((re.match(r"\[\s*([\d.]+)", line) or [0, 0])[1])
            out["kernel"] = [line for line in messages if stamp(line) >= kernel - 1][-20:]
        return out
    finally:
        os.killpg(chrome.pid, signal.SIGKILL)
        chrome.wait()
        shutil.rmtree(profile, ignore_errors=True)


def main(plan, output):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    plan = json.loads(Path(plan).read_text())
    print("machine", os.cpu_count(), "threads,", free(), "MiB free;", subprocess.run([CHROME, "--version"], capture_output=True, text=True).stdout)
    with open(output, "w") as out:
        for i, x in enumerate(plan):
            result = run(server.server_port, **x)
            out.write(json.dumps(result) + "\n")
            out.flush()
            print(i + 1, "of", len(plan), x["name"], len(result["pages"]), result["pages"][-1]["end"], flush=True)


if __name__ == "__main__":
    main(*sys.argv[1:])
