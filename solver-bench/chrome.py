"""Reuse Chrome until an error. Each navigation creates new memory and workers."""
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
from contextlib import closing
from pathlib import Path

from scenarios import ROOT, SELECTED_SHARDS, SHARDS, cases, decode, schedule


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
        if self.collect_rejections and self.path in self.worker_scripts:
            # wasm-bindgen-rayon starts the worker inside an async callback.
            # A failed promise there can leave the poll loop waiting for the timeout.
            prefix = b"self.addEventListener('unhandledrejection', e => self.postMessage({type:'bench-rejection',problem:String(e.reason)}));\n"
            return self.reply('text/javascript', prefix + self.worker_scripts[self.path])
        if not self.path.startswith("/?trial="):
            return super().do_GET()
        index = int(self.path.split("=")[1])
        task = self.tasks[index]
        params = dict(index=index, version=task["version"], settings=task["settings"], solves=task.get("solves", 2))
        html = self.template.replace("BENCHMARK_TASK", json.dumps(params))
        self.reply("text/html", html.encode())

    def do_POST(self):
        if self.path not in {"/result", "/alive"}:
            return self.send_error(404)
        data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path == "/alive":
            self.reports.put(dict(data, alive=True))
            return self.reply("application/json", b"{}")
        next_index = data["index"] + 1
        following = next_index if next_index < len(self.tasks) and "error" not in data else None
        self.reply("application/json", json.dumps({"next": following}).encode())
        self.reports.put(data)


def wait_for_result(reports, index):
    latest = {}
    while True:
        try:
            data = reports.get(timeout=45)
        except queue.Empty:
            return dict(latest, index=index, error="No page response for 45 seconds")
        if data.pop("alive", False):
            if data["index"] == index:
                latest = data
            continue
        assert data["index"] == index
        return data


def browser(tasks, site):
    class Session(Handler):
        pass

    Session.tasks = tasks
    Session.site = site
    Session.collect_rejections = any(t.get("solves") == 1 for t in tasks)
    Session.worker_scripts = {"/"+str(p.relative_to(site)):p.read_bytes()
        for p in site.glob("*/snippets/*/src/workerHelpers.no-bundler.js")} if Session.collect_rejections else {}
    Session.template = (ROOT / "site/index.html").read_text()
    if Session.collect_rejections:
        Session.template = Session.template.replace("workers.add(this);", """workers.add(this);
        this.addEventListener("message", e => {
            if (e.data?.type === "bench-rejection") workerError = e.data.problem;
        });""")
    Session.reports = queue.Queue()
    chrome = os.environ.get("CHROME", "google-chrome")
    with (http.server.ThreadingHTTPServer(("127.0.0.1", 0), Session) as server,
          tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as temp):
        threading.Thread(target=server.serve_forever, daemon=True).start()
        args = [chrome, "--headless=new", "--no-first-run", "--no-default-browser-check",
                "--disable-features=BackForwardCache", "--disable-background-networking",
                "--disable-extensions", "--disable-sync", "--use-mock-keychain",
                f"--user-data-dir={temp}", f"http://127.0.0.1:{server.server_port}/?trial=0"]
        proc = subprocess.Popen(args, stdout=subprocess.DEVNULL)
        try:
            for i in range(len(tasks)):
                report = wait_for_result(Session.reports, i)
                yield report
                if "error" in report:
                    break
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
            server.shutdown()


def run(tasks, site, output):
    machine = cpu_name()
    quick = cases()["49"][1]
    primers = [dict(version=v, settings=quick) for v in dict.fromkeys(t["version"] for t in tasks)]
    start = time.monotonic()
    index, restarts = 0, 0
    failures = []
    with output.open("x", buffering=1) as records:
        while index < len(tasks):
            with closing(browser(primers + tasks[index:], site)) as responses:
                for task in primers:
                    report = next(responses)
                    if "error" in report:
                        raise RuntimeError((task, report))
                    print("primed", task["version"], machine, report["poolSize"], "workers", flush=True)
                for response in responses:
                    task = tasks[index]
                    elapsed = time.monotonic() - start
                    if "error" in response:
                        failures.append(dict(response, elapsed=elapsed))
                        print("Trial failed", task, failures[-1], flush=True)
                        restarts += 1
                        if len(failures) == 1:
                            break
                        row = dict(task, cpu=machine, error=response["error"])
                    else:
                        pair = []
                        for result in response.pop("results"):
                            value = decode(result["value"])
                            assert value["workers"] == response["poolSize"] > 0
                            pair.append(dict(value, bytes=result["bytes"]))
                        assert len(pair) == task.get("solves", 2)
                        assert 0 < response["initialBytes"] <= response["readyBytes"] <= pair[0]["bytes"] <= pair[-1]["bytes"]
                        row = dict(task, **response, cpu=machine, results=pair)
                    row.update(index=index, elapsed=elapsed, failures=failures, restarts=restarts)
                    records.write(json.dumps(row) + "\n")
                    failures = []
                    index += 1
                    if task.get("solves") == 1 or index % 15 == 0 or index == len(tasks):
                        print(index, "of", len(tasks), "in", round(elapsed, 1), "s", flush=True)
                    if "error" in row:
                        break


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("shard", choices=SHARDS + SELECTED_SHARDS)
    parser.add_argument("output", type=Path)
    parser.add_argument("--site", type=Path, required=True)
    args = parser.parse_args()
    run(list(schedule(args.shard)), args.site, args.output)


if __name__ == "__main__":
    main()
