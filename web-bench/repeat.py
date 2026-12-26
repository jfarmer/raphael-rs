"""Solves a few long crafts once with each version on every runner.

repeat.py run <shard> <output>; repeat.py report <results>
"""
import http.server, json, statistics, sys, threading

import bench, solo

VERSIONS = ["old", "buffers", "new"]
CRAFTS = [
    ("788,70,11400,29800,325,335,100,0,3", 1),
    ("604,55,10000,27400,275,295,100,0,0", 1),
    ("773,70,9000,18700,309,296,100,0,0", 1),
    ("354,20,62955,26138,2372,284,100,3,3", 3),
    ("788,70,11400,29800,325,335,100,0,3", 0),
    ("677,40,12013,17612,321,307,100,3,3", 3),
    ("484,80,726,9720,165,173,100,0,0", 5),
    ("649,60,1700,29700,324,338,100,0,0", 0),
    ("431,80,12672,600,221,223,100,0,0", 1),
    ("598,60,8500,12893,219,270,100,1,3", 4),
]


def run(shard, output):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), bench.Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    # The first start of Chrome on a machine is slow, so its result is not kept.
    bench.solve(server.server_port, "old", CRAFTS[-1][0])
    with open(output, "w") as out:
        for i, (craft, mode) in enumerate(CRAFTS):
            first = (shard + i) % len(VERSIONS)
            for version in VERSIONS[first:] + VERSIONS[:first]:
                reply = bench.solve(server.server_port, version, solo.argument(craft, mode))
                out.write(json.dumps(dict(shard=shard, craft=craft, mode=mode, version=version, **reply, cpu=bench.cpu())) + "\n")
                out.flush()


def report(results):
    rows = {}
    for line in open(results):
        x = json.loads(line)
        rows.setdefault((x["craft"], x["mode"]), {}).setdefault(x["shard"], {})[x["version"]] = x
    print("Median time of old, then the median and range over the runners of time / old.\n")
    for (craft, mode), runs in rows.items():
        time = lambda x: statistics.median(x["seconds"][1:] or x["seconds"])
        runs = [r for r in runs.values() if len(r) == len(VERSIONS) and all(x["end"] == "finished" for x in r.values())]
        cells = []
        for v in VERSIONS[1:]:
            q = sorted(time(r[v]) / time(r["old"]) for r in runs)
            cells.append(f"{v} {statistics.median(q):.3f} ({q[0]:.3f} to {q[-1]:.3f})")
        same = len({(a, x["labels"]) for r in runs for x in r.values() for a in x["answers"]}) == 1
        print(f"- {craft} mode {mode}: {statistics.median(time(r['old']) for r in runs):.2f} s; {'; '.join(cells)}; {'same' if same else 'DIFFERENT'} answers and labels, {len(runs)} runners")


if __name__ == "__main__":
    run(int(sys.argv[2]), sys.argv[3]) if sys.argv[1] == "run" else report(sys.argv[2])
