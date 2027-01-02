"""bench.py <part> <output>: runs 1 of 12 parallel GitHub Actions jobs (3 shards x 4 samples).
Each shard has 25 crafts (5 from each of the 5 KLP buckets). Every runner runs paired A/B/A'
(`base`, `new`, `again`) in headless Chrome with 4 WASM threads:
  - Single-craft pages: all 25 crafts in the shard (cold run=0; plus run=1 warm for hard/heavy/handoff).
  - Pre-warmed shared page: 20 mixed normal+adversarial warm-up crafts followed by the shard's <=0.6s crafts.
bench.py trial <version>: solves four trial crafts with one version.
"""
import http.server
import json
import os
import platform
import queue
import random
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from urllib.parse import parse_qs, urlencode, urlparse

HERE = Path(__file__).resolve().parent
CHROME = os.environ.get("CHROME", "google-chrome")
VERSIONS = ("base", "new", "again")
TRIAL = [
    "638,80,1246,2852,252,348,80,0,0,0,0,0",
    "649,70,696,999,832,1127,100,0,4,0,0,0",
    "431,80,12672,600,221,223,100,0,0,1,0,0",
    "649,70,696,999,832,1127,100,1,0,0,0,0",
]
LIMIT = 120
SAMPLES_PER_SHARD = 4
SKIP_SINGLE_RUN1 = {"klp_fast (2-40ms)", "klp_medium (40-150ms)"}

logs, replies = {}, {}


class Handler(http.server.SimpleHTTPRequestHandler):
    extensions_map = {".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm"}

    def __init__(self, *args):
        super().__init__(*args, directory=HERE / "site")

    def end_headers(self):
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
            return self.answer(
                b"1" if "RuntimeError" in logs[self.query_id()].read_text(errors="replace") else b"0"
            )
        if not self.path.endswith(".wasm"):
            return super().do_GET()
        # Unique custom section so Chrome never reuses compiled Wasm across pages.
        mark = b"\x04mark" + str(time.time_ns()).encode()
        body = (HERE / "site" / self.path.lstrip("/")).read_bytes() + bytes([0, len(mark)]) + mark
        self.answer(body, "application/wasm")

    def do_POST(self):
        reply = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.query_id() in replies:
            replies[self.query_id()].put(reply)
        self.answer(b"")

    def log_message(self, *args):
        pass


def page(port, version, crafts, again):
    build = "base" if version == "again" else version
    id_, profile = str(time.time_ns()), Path(tempfile.mkdtemp(prefix="web-bench-"))
    logs[id_], replies[id_] = profile / "log", queue.Queue()
    url = f"http://127.0.0.1:{port}/?" + urlencode(
        dict(version=build, crafts=";".join(crafts), limit=LIMIT, again=again, id=id_)
    )
    flags = [
        "--headless=new",
        f"--user-data-dir={profile}",
        "--no-first-run",
        "--disable-extensions",
        "--disable-sync",
        "--disable-background-networking",
        "--disable-component-update",
        "--use-mock-keychain",
        "--enable-logging=stderr",
    ]
    index = run = 0
    with open(logs[id_], "w") as log:
        chrome = subprocess.Popen(
            [CHROME, *flags, url], stdout=log, stderr=log, start_new_session=True
        )
        try:
            while True:
                try:
                    reply = replies[id_].get(timeout=LIMIT + 60)
                except queue.Empty:
                    reply = dict(
                        index=index,
                        run=run,
                        end="no reply",
                        answer=None,
                        seconds=None,
                        bytes=None,
                        stats=None,
                        logs=None,
                    )
                if reply["end"] == "done":
                    return
                if reply["end"] not in ("finished", "time limit"):
                    lines = [
                        x
                        for x in logs[id_].read_text(errors="replace").splitlines()
                        if "ERROR:" in x or "CONSOLE" in x or "Error" in x
                    ]
                    reply["log"] = "\n".join(lines)[-1500:]
                yield reply
                if reply["end"] != "finished":
                    return
                index, run = (
                    (reply["index"], 1)
                    if reply["run"] == 0 and reply["seconds"] < again
                    else (reply["index"] + 1, 0)
                )
        finally:
            os.killpg(chrome.pid, signal.SIGKILL)
            chrome.wait()
            del replies[id_]
            shutil.rmtree(profile, ignore_errors=True)


def solve(port, version, crafts, again):
    first = attempt = 0
    while first < len(crafts):
        for reply in page(port, version, crafts[first:], again):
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
    names = (
        [x.split(":")[1].strip() for x in info.read_text().splitlines() if x.startswith("model name")]
        if info.exists()
        else []
    )
    return names[0] if names else platform.processor()


def start_server():
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server.server_port


def trial(version):
    solves = list(solve(start_server(), version, TRIAL, again=1))
    print(*solves, sep="\n", flush=True)
    assert all(x["end"] == "finished" and x["answer"][0].isdigit() for x in solves) and {
        x["craft"] for x in solves
    } == set(TRIAL)


def main(part, output):
    shard = part // SAMPLES_PER_SHARD
    sample = part % SAMPLES_PER_SHARD
    all_items = json.loads((HERE / "items.json").read_text())
    items = [x for x in all_items if x["shard"] == shard]
    warmup = json.loads((HERE / "warm.json").read_text())["warmup"]

    port = start_server()
    machine = dict(cpu=cpu(), cpus=os.cpu_count(), part=part, shard=shard, sample=sample)
    # Discard the first Chrome start on this runner.
    list(solve(port, "base", TRIAL[:1], again=1))

    order = list(range(len(items)))
    random.Random(1000 + part).shuffle(order)

    with open(output, "w") as out:
        # 1. Single-craft pages (cold run=0; plus run=1 warm for hard/heavy/handoff).
        for step, idx in enumerate(order):
            item = items[idx]
            again = 0 if item["bucket"] in SKIP_SINGLE_RUN1 else 10
            rot = (part + idx) % len(VERSIONS)
            v_order = VERSIONS[rot:] + VERSIONS[:rot]
            for pos, version in enumerate(v_order):
                start = time.monotonic()
                total = 0.0
                for x in solve(port, version, [item["craft"]], again=again):
                    out.write(
                        json.dumps(
                            dict(
                                kind="single",
                                bucket=item["bucket"],
                                mode=item["mode"],
                                subtag=item["subtag"],
                                position=pos,
                                crafts=1,
                                **x,
                                **machine,
                            )
                        )
                        + "\n"
                    )
                    out.flush()
                    total += x["seconds"] or 0.0
                print(
                    f"single {step + 1}/{len(order)} {version:6} {item['bucket']:22}: {total:.3f}s ({time.monotonic() - start:.2f}s wall)",
                    flush=True,
                )

        # 2. Pre-warmed shared page: 20 mixed normal+adv warm-up crafts + shard's <=0.6s crafts.
        warm_items = [
            x
            for x in items
            if x["bucket"] != "klp_heavy (0.6-3.5s)" and x["gh_s"] <= 0.65
        ]
        warm_crafts = [x["craft"] for x in warm_items]
        random.Random(2000 + part).shuffle(warm_crafts)
        warm_list = list(warmup) + warm_crafts
        # Exact position balance across 12 runners: (shard + sample) % 3 hits 0, 1, 2 four times each.
        rot = (shard + sample) % len(VERSIONS)
        v_order = VERSIONS[rot:] + VERSIONS[:rot]
        for pos, version in enumerate(v_order):
            start = time.monotonic()
            total = 0.0
            for x in solve(port, version, warm_list, again=0):
                out.write(
                    json.dumps(
                        dict(
                            kind="warm",
                            position=pos,
                            crafts=len(warm_list),
                            warmup=len(warmup),
                            **x,
                            **machine,
                        )
                    )
                    + "\n"
                )
                out.flush()
                total += x["seconds"] or 0.0
            print(
                f"warm   {version:6} ({len(warm_list)} crafts): {total:.3f}s ({time.monotonic() - start:.2f}s wall)",
                flush=True,
            )


if __name__ == "__main__":
    if sys.argv[1] == "trial":
        trial(sys.argv[2])
    else:
        main(int(sys.argv[1]), sys.argv[2])
