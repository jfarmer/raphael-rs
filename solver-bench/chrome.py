"""One Chrome per job. Each navigation gets a new module, memory and worker pool."""
import argparse
import http.server
import json
import os
import platform
import queue
import subprocess
import tempfile
import threading
import time
from pathlib import Path

from scenarios import ROOT, cases, decode, schedule


def cpu_name():
    cpuinfo = Path("/proc/cpuinfo")
    if cpuinfo.exists():
        for line in cpuinfo.read_text().splitlines():
            if line.startswith("model name"):
                return line.split(":", 1)[1].strip()
    return platform.processor()


class Handler(http.server.SimpleHTTPRequestHandler):
    extensions_map = {".js": "text/javascript", ".wasm": "application/wasm"}

    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=str(self.site), **kwargs)

    def log_message(self, *args):
        pass

    def end_headers(self):
        self.send_header("Cross-Origin-Opener-Policy", "same-origin")
        self.send_header("Cross-Origin-Embedder-Policy", "require-corp")
        super().end_headers()

    def reply(self, kind, data):
        self.send_response(200)
        self.send_header("Content-Type", kind)
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if not self.path.startswith("/?trial="):
            return super().do_GET()
        index = int(self.path.split("=")[1])
        task = self.tasks[index]
        params = dict(index=index, version=task["version"], settings=task["settings"])
        html = self.template.replace("BENCHMARK_TASK", json.dumps(params))
        self.reply("text/html", html.encode())

    def do_POST(self):
        if self.path != "/result":
            return self.send_error(404)
        data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        next_index = data["index"] + 1
        following = next_index if next_index < len(self.tasks) else None
        self.reply("application/json", json.dumps({"next": following}).encode())
        self.reports.put(data)


def run(tasks, site, output):
    Handler.tasks = tasks
    Handler.site = site
    Handler.template = (ROOT / "site/index.html").read_text()
    Handler.reports = queue.Queue()
    machine = cpu_name()
    chrome = os.environ.get("CHROME", "google-chrome")
    with (http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server,
          tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as temp,
          output.open("x", buffering=1) as records):
        threading.Thread(target=server.serve_forever, daemon=True).start()
        args = [chrome, "--headless=new", "--no-first-run", "--no-default-browser-check",
                "--disable-features=BackForwardCache", "--disable-background-networking",
                "--disable-extensions", "--disable-sync", "--use-mock-keychain",
                f"--user-data-dir={temp}", f"http://127.0.0.1:{server.server_port}/?trial=0"]
        start = time.monotonic()
        proc = subprocess.Popen(args, stdout=subprocess.DEVNULL)
        try:
            for i, task in enumerate(tasks):
                response = Handler.reports.get(timeout=390)
                assert response["index"] == i
                if "error" in response:
                    if task.get("prime"):
                        raise RuntimeError((task, response))
                    print("Failed trial", task, response, flush=True)
                    records.write(json.dumps(dict(task, **response, cpu=machine)) + "\n")
                    continue
                pair = []
                for result in response.pop("results"):
                    row = decode(result["value"])
                    assert row["workers"] == response["poolSize"] > 0
                    pair.append(dict(row, bytes=result["bytes"]))
                assert len(pair) == 2
                assert 0 < response["initialBytes"] <= response["readyBytes"] <= pair[0]["bytes"] <= pair[1]["bytes"]
                if task.get("prime"):
                    print("primed", task["version"], machine, response["poolSize"], "workers", flush=True)
                    continue
                elapsed = time.monotonic() - start
                result = dict(task, **response, cpu=machine, elapsed=elapsed, results=pair)
                records.write(json.dumps(result) + "\n")
                if (i+1) % 15 == 0 or i+1 == len(tasks):
                    print(i+1, "of", len(tasks), "including warmup in", round(elapsed, 1), "s", flush=True)
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
            server.shutdown()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("shard", type=int, choices=range(4))
    parser.add_argument("round", type=int, choices=range(3))
    parser.add_argument("output", type=Path)
    parser.add_argument("--site", default=ROOT / "site", type=Path)
    parser.add_argument("--smoke", action="store_true")
    args = parser.parse_args()
    tasks = list(schedule(args.round, args.shard))
    assert len(tasks) == 150
    if args.smoke:
        ordered = sorted([t for t in tasks if t["version"] == "current"], key=lambda t: t["bucket"])
        tasks = [ordered[-1], ordered[0], ordered[-1], ordered[0]]
    else:
        quick = min(cases(), key=lambda case: case["weight_ms"])
        primer = [dict(prime=True, version=t["version"], settings=quick["settings"]) for t in tasks[:3]]
        tasks = primer + tasks
    run(tasks, args.site, args.output)


if __name__ == "__main__":
    main()
