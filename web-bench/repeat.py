"""Solves a few long crafts once with each version on every runner.

repeat.py run <shard> <output>; repeat.py report <results>
"""
import http.server, json, statistics, sys, threading

import bench, solo

VERSIONS = ["base", "lookup", "fix", "reciprocal"]
CRAFTS = [
    ("773,25,19800,1100,309,296,100,0,0", 0),
    ("619,60,3856,12323,257,297,100,0,0", 1),
    ("634,65,12000,32300,202,225,100,0,3", 0),
    ("598,60,8500,12893,219,270,100,1,3", 4),
    ("788,60,8500,19500,325,335,100,0,3", 0),
    ("636,55,9700,11600,308,290,100,0,0", 0),
]


def run(shard, output):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), bench.Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    # The first start of Chrome on a machine is slow, so its result is not kept.
    bench.solve(server.server_port, "base", CRAFTS[-1][0])
    with open(output, "w") as out:
        for i, (craft, mode) in enumerate(CRAFTS):
            first = (shard + i) % 4
            for version in VERSIONS[first:] + VERSIONS[:first]:
                reply = bench.solve(server.server_port, version, solo.argument(craft, mode))
                out.write(json.dumps(dict(shard=shard, craft=craft, mode=mode, version=version, **reply, cpu=bench.cpu())) + "\n")
                out.flush()


def report(results):
    rows = {}
    for line in open(results):
        x = json.loads(line)
        rows.setdefault((x["craft"], x["mode"]), {}).setdefault(x["shard"], {})[x["version"]] = x
    print("Median time of base, then the median and range over the runners of time / base.\n")
    for (craft, mode), runs in rows.items():
        time = lambda x: statistics.median(x["seconds"][1:] or x["seconds"])
        runs = [r for r in runs.values() if len(r) == 4 and all(x["end"] == "finished" for x in r.values())]
        cells = []
        for v in VERSIONS[1:]:
            q = sorted(time(r[v]) / time(r["base"]) for r in runs)
            cells.append(f"{v} {statistics.median(q):.3f} ({q[0]:.3f} to {q[-1]:.3f})")
        same = len({(a, x["labels"]) for r in runs for x in r.values() for a in x["answers"]}) == 1
        print(f"- {craft} mode {mode}: {statistics.median(time(r['base']) for r in runs):.2f} s; {'; '.join(cells)}; {'same' if same else 'DIFFERENT'} answers and labels, {len(runs)} runners")


if __name__ == "__main__":
    run(int(sys.argv[2]), sys.argv[3]) if sys.argv[1] == "run" else report(sys.argv[2])
