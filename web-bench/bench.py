"""bench.py <job> <jobs> <output>: solves its share of `crafts.txt` with each version in headless Chrome.
bench.py 0 1 trial: solves four crafts, and fails unless the answers are equal.

Every version of every craft opens a new Chrome with an empty profile, and solves the craft at least twice on one
page. The versions run one after the other, and the first one rotates from craft to craft.
"""
import http.server, json, os, platform, random, shutil, signal, subprocess, sys, tempfile, threading, time
from pathlib import Path
from urllib.parse import parse_qs, urlencode, urlparse

HERE = Path(__file__).resolve().parent
CHROME = os.environ.get("CHROME", "google-chrome")
VERSIONS = ("base", "new", "base-again")
TRIAL = ["638,80,1246,2852,252,348,80,0,0,0,0,0", "649,70,696,999,832,1127,100,0,4,0,0,0", "431,80,12672,600,221,223,100,0,0,0,0,0", "655,50,9800,27900,261,280,100,0,3,0,0,0"]
# At most this many solves for each page. All after the second only run while the page is under 2 s.
RUNS = 6
# Seconds for one solve.
LIMIT = 120
# Shifts which version comes first, so that three runs have each version of a craft in each position.
RUN = int(os.environ.get("RUN", "0"))
# Milliseconds. Chrome is still busy when a page has just loaded.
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


def solve(port, version, craft, runs, wait=0):
    return solve_some(port, version, [craft], runs, wait)[0]


def solve_all(port, version, crafts, runs, wait=0):
    """Solves the crafts in one Chrome, each on a new page. Starts a new Chrome after a craft that fails."""
    done = []
    while len(done) < len(crafts):
        done += solve_some(port, version, crafts[len(done):], runs, wait)
    return done


def solve_some(port, version, crafts, runs, wait=0):
    id, profile = str(time.time_ns()), Path(tempfile.mkdtemp(prefix="web-bench-"))
    logs[id], replies[id], waiting[id] = profile / "log", [], list(crafts[1:])
    url = f"http://127.0.0.1:{port}/?" + urlencode(dict(version=version, craft=crafts[0], limit=LIMIT, runs=runs, id=id, wait=wait))
    flags = ["--headless=new", f"--user-data-dir={profile}", "--no-first-run", "--disable-extensions", "--disable-sync",
             "--disable-background-networking", "--disable-component-update", "--use-mock-keychain", "--enable-logging=stderr"]
    with open(logs[id], "w") as log:
        chrome = subprocess.Popen([CHROME, *flags, url], stdout=log, stderr=log, start_new_session=True)
        try:
            for i in range(len(crafts)):
                with arrived:
                    # Leaves time for Chrome to start, for two solves, and for the last one to stop.
                    if not arrived.wait_for(lambda: len(replies[id]) > i, 2 * LIMIT + 60):
                        end = "no reply: " + logs[id].read_text(errors="replace")[-600:]
                        return replies[id] + [dict(answers=[], seconds=[], logs=[], stats=[], bytes=None, threads=None, end=end)]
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


def main(job, jobs, output):
    """Each job takes every `jobs`-th craft of `crafts.txt`, which is sorted by group."""
    crafts = [x.split() for x in (HERE / "crafts.txt").read_text().splitlines()]
    mine = list(enumerate(crafts))[job::jobs]
    random.Random(job).shuffle(mine)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    machine = dict(cpu=cpu(), cpus=os.cpu_count(), job=job)
    # The first start of Chrome on a machine is slow, so its result is not kept.
    solve(server.server_port, "base", TRIAL[0], RUNS, WAIT)
    if output == "trial":
        for craft in TRIAL:
            done = {version: solve(server.server_port, version, craft, RUNS, WAIT) for version in VERSIONS}
            for version, reply in done.items():
                print(craft, version, reply, flush=True)
            assert all(x["end"] == "finished" for x in done.values())
            assert len({a for x in done.values() for a in x["answers"]}) == 1
        return
    with open(output, "w") as out:
        for i, (place, (group, craft)) in enumerate(mine):
            first = (place // jobs + RUN) % len(VERSIONS)
            for position, version in enumerate(VERSIONS[first:] + VERSIONS[:first]):
                reply = solve(server.server_port, version, craft, RUNS, WAIT)
                out.write(json.dumps(dict(craft=craft, group=int(group), version=version, position=position, run=RUN, **reply, **machine)) + "\n")
                out.flush()
                print(f"{i + 1}/{len(mine)} {version:10} {craft}: {reply['end'][:200]} {[round(s, 4) for s in reply['seconds']]}", flush=True)


if __name__ == "__main__":
    main(int(sys.argv[1]), int(sys.argv[2]), sys.argv[3])
