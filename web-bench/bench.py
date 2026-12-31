"""bench.py <machine> <machines> <output>: solves the crafts of plan-probe/gate3/crafts.json in headless Chrome with each build.

Each pair of solves is on a new page. Writes one JSON line for each version of each craft.
"""
import http.server, json, os, platform, random, shutil, signal, subprocess, sys, tempfile, threading, time
from pathlib import Path
from urllib.parse import parse_qs, urlencode, urlparse

HERE = Path(__file__).resolve().parent
CHROME = os.environ.get("CHROME", "google-chrome")
# `again` is the same as `base`, so the difference between the two is noise.
ORDER = ["base", "calculated", "rule", "again"]
BATCH = 8
LIMIT = 60
# The first solve of a page is also a measurement, because the website often solves once.
RUNS = 2
# Chrome is still busy when a page has just loaded.
WAIT = 300

replies, logs, waiting, arrived = {}, {}, {}, threading.Condition()


class Handler(http.server.SimpleHTTPRequestHandler):
    extensions_map = {".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm"}

    def __init__(self, *args):
        super().__init__(*args, directory=HERE / "site")

    def end_headers(self):
        # Chrome allows shared memory only on pages with these headers.
        self.send_header("Cross-Origin-Opener-Policy", "same-origin")
        self.send_header("Cross-Origin-Embedder-Policy", "require-corp")
        super().end_headers()

    def query_id(self):
        return parse_qs(urlparse(self.path).query)["id"][0]

    def do_GET(self):
        if self.path.endswith(".wasm"):
            # Chrome reuses the compiled code of a file that it has seen. An extra section with other contents
            # makes each file new, so that every craft starts with code that is not optimized yet.
            mark = b"\x04mark" + str(time.time_ns()).encode()
            body = (HERE / "site" / self.path.lstrip("/")).read_bytes() + bytes([0, len(mark)]) + mark
            self.send_response(200)
            self.send_header("Content-Type", "application/wasm")
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            return self.wfile.write(body)
        if not self.path.startswith("/crashed"):
            return super().do_GET()
        crashed = b"1" if "RuntimeError" in logs[self.query_id()].read_text(errors="replace") else b"0"
        self.send_response(200)
        self.send_header("Content-Length", "1")
        self.end_headers()
        self.wfile.write(crashed)

    def do_POST(self):
        reply = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        with arrived:
            replies[self.query_id()].append(reply)
            # The page solves the next craft, unless this one failed.
            more = waiting[self.query_id()] if reply["end"] == "finished" else []
            body = more.pop(0).encode() if more else b""
            arrived.notify_all()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


def solve_all(port, jobs):
    """Solves the jobs (craft, version) in one Chrome, each on a new page. Starts a new Chrome after one that fails."""
    done = []
    while len(done) < len(jobs):
        done += solve_some(port, jobs[len(done):])
    return done


def solve_some(port, jobs):
    id, profile = str(time.time_ns()), Path(tempfile.mkdtemp(prefix="web-bench-"))
    logs[id], replies[id], waiting[id] = profile / "log", [], [" ".join(job) for job in jobs[1:]]
    url = f"http://127.0.0.1:{port}/?" + urlencode(dict(craft=jobs[0][0], version=jobs[0][1], limit=LIMIT, runs=RUNS, id=id, wait=WAIT))
    flags = ["--headless=new", f"--user-data-dir={profile}", "--no-first-run", "--disable-extensions", "--disable-sync",
             "--disable-background-networking", "--disable-component-update", "--use-mock-keychain", "--enable-logging=stderr"]
    with open(logs[id], "w") as log:
        chrome = subprocess.Popen([CHROME, *flags, url], stdout=log, stderr=log, start_new_session=True)
        try:
            for i in range(len(jobs)):
                with arrived:
                    # Leaves time for Chrome to start and for the last solve to stop.
                    if not arrived.wait_for(lambda: len(replies[id]) > i, RUNS * LIMIT + 50):
                        end = "no reply: " + logs[id].read_text(errors="replace")[-600:]
                        return replies[id] + [dict(answers=[], seconds=[], stats=[], bytes=None, threads=None, end=end)]
                    if replies[id][i]["end"] != "finished":
                        break
            return replies[id]
        finally:
            # Chrome often needs over 5 s to end by itself, and nothing of its profile is kept.
            os.killpg(chrome.pid, signal.SIGKILL)
            chrome.wait()
            shutil.rmtree(profile, ignore_errors=True)


def cpu():
    info = Path("/proc/cpuinfo")
    names = [x.split(":")[1].strip() for x in info.read_text().splitlines() if x.startswith("model name")] if info.exists() else []
    return names[0] if names else platform.processor()


def main(round, parts, output):
    crafts = json.loads((HERE / "../plan-probe/gate3/crafts.json").read_text())
    # Each craft is solved on several machines, see `draw_timed.py`.
    crafts = [x for x in crafts if round % parts in x["rounds"]]
    random.Random(round).shuffle(crafts)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    # The first start of Chrome on a machine is slow, so its result is not kept.
    solve_all(server.server_port, [(crafts[0]["craft"], "base")])
    with open(output, "w") as out:
        for i in range(0, len(crafts), BATCH):
            jobs = []
            for j, x in enumerate(crafts[i:i + BATCH]):
                first = (i + j + round) % len(ORDER)
                jobs += [(x, name) for name in ORDER[first:] + ORDER[:first]]
            for (x, name), reply in zip(jobs, solve_all(server.server_port, [(x["craft"], name) for x, name in jobs])):
                out.write(json.dumps(dict(x, version=name, round=round, cpu=cpu(), cpus=os.cpu_count(), **reply)) + "\n")
            out.flush()
            print(min(i + BATCH, len(crafts)), "of", len(crafts), flush=True)


if __name__ == "__main__":
    main(int(sys.argv[1]), int(sys.argv[2]), sys.argv[3])
