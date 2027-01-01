"""bench.py <job> <jobs> <output>: solves its share of `items.json` with stock and with Tropical in headless Chrome.
bench.py trial <version>: solves four crafts with one version, and fails unless every solve finishes.
bench.py plan <jobs>: prints the work of each job.
bench.py repeat <job> <output>: solves a quarter of the small crafts in `repeat.json` on pages that are warmed up.

An item is one craft, or a pack of small crafts, because starting Chrome takes longer than solving one of them. Each version of an item
opens a new Chrome with an empty profile. Large crafts do not share a Chrome, because it frees the memory of earlier crafts too late.
The two versions run one after the other on the same machine, and the one that goes first changes from item to item.

The output has one line for each solve. `run` is 0 for the first solve of a craft and 1 for the second. `end` is "finished", "time limit",
"crashed", "no reply" or "error: ...". A solver that gives up by itself has "finished" and its error as `answer`. After a failure the crafts
behind it continue on a new page. Crashes, errors and missing replies are tried a second time (`attempt` 1).
"""
import http.server, json, os, platform, queue, random, shutil, signal, subprocess, sys, tempfile, threading, time
from pathlib import Path
from urllib.parse import parse_qs, urlencode, urlparse

HERE = Path(__file__).resolve().parent
CHROME = os.environ.get("CHROME", "google-chrome")
VERSIONS = ("stock", "tropical")
TRIAL = ["638,80,1246,2852,252,348,80,0,0,0,0,0", "649,70,696,999,832,1127,100,0,4,0,0,0", "431,80,12672,600,221,223,100,0,0,0,0,0", "649,70,696,999,832,1127,100,1,0,0,0,0"]
# Seconds for starting Chrome and loading a page, on average. `share` adds them to the time of each page.
START = 0.8
# Seconds for one solve.
LIMIT = 120
# A craft is solved a second time if the first solve takes less than this many seconds.
AGAIN = 1

logs, replies = {}, {}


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

    def answer(self, body, type="text/plain"):
        self.send_response(200)
        self.send_header("Content-Type", type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path.startswith("/crashed"):
            return self.answer(b"1" if "RuntimeError" in logs[self.query_id()].read_text(errors="replace") else b"0")
        if not self.path.endswith(".wasm"):
            return super().do_GET()
        # Chrome reuses the compiled code of a file that it has seen. An extra section with other contents
        # makes each file new, so that every page starts with code that is not optimized yet.
        mark = b"\x04mark" + str(time.time_ns()).encode()
        self.answer((HERE / "site" / self.path.lstrip("/")).read_bytes() + bytes([0, len(mark)]) + mark, "application/wasm")

    def do_POST(self):
        reply = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.query_id() in replies:
            replies[self.query_id()].put(reply)
        self.answer(b"")

    def log_message(self, *args):
        pass


def page(port, version, crafts):
    """Yields the solves of one page. The last one is a failure, unless all crafts finished."""
    id, profile = str(time.time_ns()), Path(tempfile.mkdtemp(prefix="web-bench-"))
    logs[id], replies[id] = profile / "log", queue.Queue()
    url = f"http://127.0.0.1:{port}/?" + urlencode(dict(version=version, crafts=";".join(crafts), limit=LIMIT, again=AGAIN, id=id))
    flags = ["--headless=new", f"--user-data-dir={profile}", "--no-first-run", "--disable-extensions", "--disable-sync",
             "--disable-background-networking", "--disable-component-update", "--use-mock-keychain", "--enable-logging=stderr"]
    index = run = 0
    with open(logs[id], "w") as log:
        chrome = subprocess.Popen([CHROME, *flags, url], stdout=log, stderr=log, start_new_session=True)
        try:
            while True:
                try:
                    # Leaves time for Chrome to start and for a solve to stop.
                    reply = replies[id].get(timeout=LIMIT + 60)
                except queue.Empty:
                    reply = dict(index=index, run=run, end="no reply", answer=None, seconds=None, bytes=None, stats=None)
                if reply["end"] == "done":
                    return
                if reply["end"] not in ("finished", "time limit"):
                    lines = [x for x in logs[id].read_text(errors="replace").splitlines() if "ERROR:" in x or "CONSOLE" in x or "Error" in x]
                    reply["log"] = "\n".join(lines)[-1500:]
                yield reply
                if reply["end"] != "finished":
                    return
                index, run = (reply["index"], 1) if reply["run"] == 0 and reply["seconds"] < AGAIN else (reply["index"] + 1, 0)
        finally:
            # Chrome often needs over 5 s to end by itself, and nothing of its profile is kept.
            os.killpg(chrome.pid, signal.SIGKILL)
            chrome.wait()
            del replies[id]
            shutil.rmtree(profile, ignore_errors=True)


def solve(port, version, crafts):
    """Yields all solves of an item, on as many pages as its failures need."""
    first = attempt = 0
    while first < len(crafts):
        for reply in page(port, version, crafts[first:]):
            reply["index"] += first
            yield dict(craft=crafts[reply["index"]], version=version, attempt=attempt, **reply)
            if reply["end"] == "finished":
                attempt = 0
        if reply["end"] == "finished":
            return
        if reply["end"] == "time limit" or attempt == 1:
            first, attempt = reply["index"] + 1, 0
        else:
            first, attempt = reply["index"], 1


def cpu():
    info = Path("/proc/cpuinfo")
    names = [x.split(":")[1].strip() for x in info.read_text().splitlines() if x.startswith("model name")] if info.exists() else []
    return names[0] if names else platform.processor()


def share(job, jobs):
    """The places in `items.json` and the crafts for this job, and its expected seconds. The `seconds` of an item are the expected time
    of its solves with both versions. The slowest item goes first, always to the job with the least work so far."""
    items = json.loads((HERE / "items.json").read_text())
    cost = [x["seconds"] + len(VERSIONS) * START for x in items]
    work, mine = [0] * jobs, []
    for place in sorted(range(len(items)), key=lambda x: -cost[x]):
        least = work.index(min(work))
        work[least] += cost[place]
        if least == job:
            mine.append((place, items[place]["crafts"]))
    return mine, work[job]


def start_server():
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server.server_port


def trial(version):
    solves = list(solve(start_server(), version, TRIAL))
    print(*solves, sep="\n", flush=True)
    assert all(x["end"] == "finished" and x["answer"][0].isdigit() for x in solves) and {x["craft"] for x in solves} == set(TRIAL)


def repeat(job):
    """The pages of one job. Jobs 0 to 3 solve all crafts of `repeat.json` once, and so do each four jobs after them. Every page starts
    with 20 other crafts, because WebAssembly code is slow until Chrome has optimized it. Their solves have an `index` below 20."""
    crafts = json.loads((HERE / "repeat.json").read_text())
    random.Random(job // 4).shuffle(crafts)
    order, mine = random.Random(job), crafts[job % 4 :: 4]
    others = crafts[(job + 1) % 4 :: 4]
    return [(job + place, order.sample(others, 20) + mine[i : i + 60]) for place, i in enumerate(range(0, len(mine), 60))]


def main(job, mine, output):
    port = start_server()
    machine = dict(cpu=cpu(), cpus=os.cpu_count(), job=job)
    # The first start of Chrome on a machine is slow, so its result is not kept.
    list(solve(port, "stock", TRIAL[:1]))
    with open(output, "w") as out:
        for i, (place, crafts) in enumerate(mine):
            for position, version in enumerate(VERSIONS if place % 2 == 0 else VERSIONS[::-1]):
                start, total, ends = time.monotonic(), 0, []
                for x in solve(port, version, crafts):
                    out.write(json.dumps(dict(place=place, crafts=len(crafts), position=position, **x, **machine)) + "\n")
                    out.flush()
                    total += x["seconds"] or 0
                    if x["end"] != "finished" or not x["answer"][0].isdigit():
                        ends.append(f"{x['craft']} {x['end']} {(x['answer'] or '')[:80]}")
                print(f"{i + 1}/{len(mine)} {version:8} {crafts[0]} ({len(crafts)}): {total:.3f} s of {time.monotonic() - start:.2f} s", *ends, flush=True)


if __name__ == "__main__":
    if sys.argv[1] == "trial":
        trial(sys.argv[2])
    elif sys.argv[1] == "plan":
        jobs = int(sys.argv[2])
        print([(len(mine), round(work)) for mine, work in (share(job, jobs) for job in range(jobs))])
    elif sys.argv[1] == "repeat":
        main(int(sys.argv[2]), repeat(int(sys.argv[2])), sys.argv[3])
    else:
        job, jobs = int(sys.argv[1]), int(sys.argv[2])
        mine, _ = share(job, jobs)
        random.Random(job).shuffle(mine)
        main(job, mine, sys.argv[3])
