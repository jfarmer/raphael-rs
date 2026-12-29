"""bench.py <crafter number> <seed> <output>: solves crafts with stock and Tropical in headless Chrome.

Takes 36 random crafts of one crafter and its share of the bellwethers from `crafts.csv`. Every solve
opens a new Chrome with an empty profile. Writes one JSON line for each version of each craft.
"""
import csv, http.server, json, os, platform, random, shutil, signal, subprocess, sys, tempfile, threading, time
from pathlib import Path
from urllib.parse import parse_qs, urlencode, urlparse

HERE = Path(__file__).resolve().parent
CHROME = os.environ.get("CHROME", "google-chrome")
VERSIONS = ("stock", "tropical")
CRAFTERS = 12
RANDOM_CRAFTS = 36
BELLWETHER_RUNS = 3
LIMIT = 360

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
                    # Leaves time for Chrome to start, for up to 10 s of repeated solves, and for the last one to stop.
                    if not arrived.wait_for(lambda: len(replies[id]) > i, LIMIT + 50):
                        end = "no reply: " + logs[id].read_text(errors="replace")[-600:]
                        return replies[id] + [dict(answers=[], seconds=[], bytes=None, threads=None, end=end)]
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


def main(crafter, seed, output):
    crafts = list(csv.DictReader(open(HERE / "crafts.csv")))
    mine = [x for x in crafts if x["crafter"] == list(dict.fromkeys(x["crafter"] for x in crafts))[crafter]]
    rng = random.Random(f"{seed} {crafter}")
    plan = [(x, "random", 0) for x in rng.sample(mine, RANDOM_CRAFTS)]
    bellwethers = [x for x in crafts if x["bellwether"]][crafter::CRAFTERS]
    plan += [(x, "bellwether", run) for run in range(BELLWETHER_RUNS) for x in bellwethers]
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    machine = dict(cpu=cpu(), cpus=os.cpu_count(), seed=seed)
    # The first start of Chrome on a machine is slow, so its result is not kept.
    solve(server.server_port, "tropical", mine[0]["craft"], 6)
    with open(output, "w") as out:
        for i, (x, group, run) in enumerate(plan):
            for version in VERSIONS if i % 2 else VERSIONS[::-1]:
                reply = solve(server.server_port, version, x["craft"], 6)
                out.write(json.dumps(dict(x, group=group, run=run, version=version, **reply, **machine)) + "\n")
                out.flush()
                print(f"{i + 1}/{len(plan)} {group} {version:8} {x['recipe']}: {reply['end']} {[round(s, 3) for s in reply['seconds']]}", flush=True)


if __name__ == "__main__":
    main(int(sys.argv[1]), sys.argv[2], sys.argv[3])
