"""bench.py <job> <jobs> <output>: solves its share of `items.json` with each version in headless Chrome.
bench.py trial <version>: solves four crafts with one version, and fails unless every solve finishes.
bench.py plan <jobs>: prints the work of each job.

An item is one craft, or a pack of small crafts, because starting Chrome takes longer than solving one of them. Every version of an item
opens a new Chrome with an empty profile, and solves the crafts twice on one page. Large crafts do not share a Chrome, because it frees the
memory of earlier crafts too late. The versions run one after the other, and the first one rotates from item to item.
"""
import http.server, json, os, platform, random, shutil, signal, subprocess, sys, tempfile, threading, time
from pathlib import Path
from urllib.parse import parse_qs, urlencode, urlparse

HERE = Path(__file__).resolve().parent
CHROME = os.environ.get("CHROME", "google-chrome")
VERSIONS = ("base", "middle", "new", "base-again")
# Only one of this many items is solved with `base-again`, which shows the noise.
AGAIN = 4
TRIAL = ["638,80,1246,2852,252,348,80,0,0,0,0,0", "649,70,696,999,832,1127,100,0,4,0,0,0", "431,80,12672,600,221,223,100,0,0,0,0,0", "655,50,9800,27900,261,280,100,0,3,0,0,0"]
# Solves for each page. `report.py` reads the first and the second.
RUNS = 2
# Seconds for starting Chrome and loading a page, on average. `share` adds them to the time of each page.
START = 0.75
# Seconds for one solve.
LIMIT = 120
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


def solve(port, version, crafts, runs, wait=0):
    return solve_some(port, version, [";".join(crafts)], runs, wait)[0]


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


def versions(place):
    """The versions for an item, in the order in which they run."""
    used = VERSIONS if place % AGAIN == 0 else VERSIONS[:-1]
    first = place // (AGAIN if place % AGAIN == 0 else 1) % len(used)
    return used[first:] + used[:first]


def share(job, jobs):
    """The places in `items.json` and the items for this job, and its expected seconds. An item has the expected time of its solves
    with one version. The slowest item goes first, always to the job with the least work so far."""
    items = json.loads((HERE / "items.json").read_text())
    cost = [len(versions(place)) * (x["seconds"] + START) for place, x in enumerate(items)]
    work, mine = [0] * jobs, []
    for place in sorted(range(len(items)), key=lambda x: -cost[x]):
        least = work.index(min(work))
        work[least] += cost[place]
        if least == job:
            mine.append((place, items[place]))
    return mine, work[job]


def start_server():
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server.server_port


def trial(version):
    port = start_server()
    for crafts in [*([x] for x in TRIAL), TRIAL]:
        reply = solve(port, version, crafts, RUNS, WAIT)
        print(crafts, version, reply, flush=True)
        assert reply["end"] == "finished" and reply["answers"][: len(crafts)] == reply["answers"][len(crafts) :]


def main(job, jobs, output):
    mine, _ = share(job, jobs)
    random.Random(job).shuffle(mine)
    port = start_server()
    machine = dict(cpu=cpu(), cpus=os.cpu_count(), job=job)
    # The first start of Chrome on a machine is slow, so its result is not kept.
    solve(port, "base", TRIAL[:1], RUNS, WAIT)
    with open(output, "w") as out:
        for i, (place, item) in enumerate(mine):
            for position, version in enumerate(versions(place)):
                start = time.monotonic()
                reply = solve(port, version, item["crafts"], RUNS, WAIT)
                took = round(time.monotonic() - start, 2)
                out.write(json.dumps(dict(place=place, group=item["group"], crafts=item["crafts"], version=version, position=position, took=took, **reply, **machine)) + "\n")
                out.flush()
                print(f"{i + 1}/{len(mine)} {version:10} {item['crafts'][0]} ({len(item['crafts'])}): {reply['end'][:200]} {sum(reply['seconds']):.3f} s of {took} s", flush=True)


if __name__ == "__main__":
    if sys.argv[1] == "trial":
        trial(sys.argv[2])
    elif sys.argv[1] == "plan":
        jobs = int(sys.argv[2])
        print([(len(mine), round(work)) for mine, work in (share(job, jobs) for job in range(jobs))])
    else:
        main(int(sys.argv[1]), int(sys.argv[2]), sys.argv[3])
