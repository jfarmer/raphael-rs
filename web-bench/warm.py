"""Measures what a warm-up does to the first solve of a page. Each solve opens a new Chrome with an empty profile.

warm.py run <shard> <output>; warm.py report <results>
"""
import csv, http.server, json, random, statistics, sys, threading

import bench

SHARDS = 6
CRAFTS = 72
WARM = {
    "nothing": "",
    "memory": "memory",
    "small": "773,80,1080,3600,646,805,100,0,4",
    "medium": "484,25,8448,8160,165,173,100,0,0",
}


def run(shard, output):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), bench.Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    crafts = [x["craft"] for x in csv.DictReader(open(bench.HERE / "crafts.csv")) if x["craft"] not in WARM.values()]
    mine = random.Random(1).sample(crafts, CRAFTS)[shard::SHARDS]
    # The first start of Chrome on a machine is slow, so its result is not kept.
    bench.solve(server.server_port, "new", mine[0])
    names = list(WARM)
    with open(output, "w") as out:
        for i, craft in enumerate(mine):
            for name in names[i % 4:] + names[:i % 4]:
                reply = bench.solve(server.server_port, "new", craft, WARM[name])
                out.write(json.dumps(dict(craft=craft, name=name, **reply, cpu=bench.cpu())) + "\n")
                out.flush()


def report(results):
    rows = {}
    for line in open(results):
        x = json.loads(line)
        rows.setdefault(x["craft"], {})[x["name"]] = x
    rows = {k: r for k, r in rows.items() if len(r) == 4 and all(x["end"] == "finished" and len(x["seconds"]) > 1 for x in r.values())}
    median = statistics.median
    every = [x for r in rows.values() for x in r.values()]
    print(f"{len(rows)} crafts. Load the module: {median(x['load'] for x in every):.3f} s. Start the threads: {median(x['pool'] for x in every):.3f} s.\n")
    for name in WARM:
        x = [r[name] for r in rows.values()]
        print(f"- {name}: the warm-up takes {median(y['warm'] for y in x):.3f} s and leaves {median(y['warmBytes'] for y in x) / 2**20:.0f} MiB")
    later = {k: median(median(x["seconds"][1:]) for x in r.values()) for k, r in rows.items()}
    print("\n| Later solves | Crafts | " + " | ".join(f"first after {n}" for n in WARM) + " | later |\n|" + "---|" * 7)
    for low, high in ((0, .02), (.02, .05), (.05, .2), (.2, 1), (1, 99)):
        group = [k for k in rows if low <= later[k] < high]
        if group:
            cells = [median(rows[k][n]["seconds"][0] for k in group) for n in WARM] + [median(later[k] for k in group)]
            print(f"| {low} to {high} s | {len(group)} | " + " | ".join(f"{c:.3f}" for c in cells) + " |")
    print(f"\nCrafts with different answers: {sum(len({a for x in r.values() for a in x['answers']}) > 1 for r in rows.values())}")


if __name__ == "__main__":
    run(int(sys.argv[2]), sys.argv[3]) if sys.argv[1] == "run" else report(sys.argv[2])
