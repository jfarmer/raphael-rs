"""bench.py <job> <output>: solves the crafts of one job in `rounds.json` in headless Chrome.

Each round of a craft solves it with every version in a random order on one machine. The rounds of
a craft are on different machines. Every solve opens a new Chrome with an empty profile.
"""
import http.server, json, os, platform, random, shutil, signal, subprocess, sys, tempfile, threading, time
from pathlib import Path
from urllib.parse import parse_qs, urlencode, urlparse

HERE = Path(__file__).resolve().parent
CHROME = os.environ.get("CHROME", "google-chrome")
VERSIONS = ("base", "new", "base-again")
LIMIT = 90

replies, logs, arrived = {}, {}, threading.Condition()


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
        if not self.path.startswith("/crashed"):
            return super().do_GET()
        crashed = b"1" if "RuntimeError" in logs[self.query_id()].read_text(errors="replace") else b"0"
        self.send_response(200)
        self.send_header("Content-Length", "1")
        self.end_headers()
        self.wfile.write(crashed)

    def do_POST(self):
        reply = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.send_response(204)
        self.end_headers()
        with arrived:
            replies[self.query_id()] = reply
            arrived.notify_all()

    def log_message(self, *args):
        pass


def solve(port, version, craft):
    id, profile = str(time.time_ns()), Path(tempfile.mkdtemp(prefix="web-bench-"))
    logs[id] = profile / "log"
    url = f"http://127.0.0.1:{port}/?" + urlencode(dict(version=version, craft=craft, limit=LIMIT, id=id))
    flags = ["--headless=new", f"--user-data-dir={profile}", "--no-first-run", "--disable-extensions", "--disable-sync",
             "--disable-background-networking", "--disable-component-update", "--use-mock-keychain", "--enable-logging=stderr"]
    with open(logs[id], "w") as log:
        chrome = subprocess.Popen([CHROME, *flags, url], stdout=log, stderr=log, start_new_session=True)
        try:
            with arrived:
                # Leaves time for Chrome to start, for up to 10 s of repeated solves, and for the last one to stop.
                if arrived.wait_for(lambda: id in replies, LIMIT + 50):
                    return replies.pop(id)
            return dict(answers=[], seconds=[], bytes=None, threads=None, end="no reply: " + logs[id].read_text(errors="replace")[-600:])
        finally:
            os.killpg(chrome.pid, signal.SIGTERM)
            try:
                chrome.wait(5)
            except subprocess.TimeoutExpired:
                os.killpg(chrome.pid, signal.SIGKILL)
                chrome.wait()
            shutil.rmtree(profile, ignore_errors=True)


def cpu():
    info = Path("/proc/cpuinfo")
    names = [x.split(":")[1].strip() for x in info.read_text().splitlines() if x.startswith("model name")] if info.exists() else []
    return names[0] if names else platform.processor()


def main(job, output):
    plan = json.load(open(HERE / "rounds.json"))[job]
    rng = random.Random(job)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    machine = dict(cpu=cpu(), cpus=os.cpu_count(), job=job)
    # The first start of Chrome on a machine is slow, so its result is not kept.
    solve(server.server_port, "new", plan[0][0])
    with open(output, "w") as out:
        for i, (craft, round) in enumerate(plan):
            for place, version in enumerate(rng.sample(VERSIONS, len(VERSIONS))):
                reply = solve(server.server_port, version, craft)
                out.write(json.dumps(dict(craft=craft, round=round, place=place, version=version, **reply, **machine)) + "\n")
                out.flush()
                print(f"{i + 1}/{len(plan)} {version:10} {craft}: {reply['end']} {reply['seconds']}", flush=True)


if __name__ == "__main__":
    main(int(sys.argv[1]), sys.argv[2])
