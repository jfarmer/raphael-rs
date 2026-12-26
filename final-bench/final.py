"""final.py: compares two commits on all crafts of `web-bench/crafts.csv` and the other crafts of `solo.py`.

final.py web <shard> <shards> <output>, final.py native <shard> <shards> <output>
final.py repeat <part> <output>: repeats a few crafts in Chrome with a third version `again`, a copy of `old`.
final.py report web.jsonl native.jsonl repeat.jsonl
"""
import collections, csv, http.server, json, os, random, statistics, sys, threading
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent / "web-bench"), str(HERE.parent / "native-bench")]
import bench, native, solo, summary

SEED = "final"
REPEAT = [
    ["579,80,3154,18247,148,318,100,3,1,1,1,0"],
    ["579,80,3154,18247,148,318,100,3,1,1,1,0"],
    ["788,70,11400,29800,325,335,100,0,3,0,0,0", "619,80,6600,12000,191,197,100,0,0,0,0,0", "484,80,23400,700,165,173,100,0,0,1,0,0"],
    ["634,80,4620,10680,192,198,100,0,3,0,0,0", "634,25,5478,5040,192,198,100,0,3,0,0,0"],
]
REPEATS = 12  # A multiple of the three orders.
ordinary = solo.plan


def plan(_):
    catalog = list(csv.DictReader(open(bench.HERE / "crafts.csv")))
    known = {x["craft"] for x in catalog}
    out = [("catalog, " + x["crafter"], x["recipe"], x["craft"], 0) for x in catalog]
    out += [x for x in ordinary(SEED) if x[3] or x[2] not in known]
    random.Random(0).shuffle(out)
    return out


def repeat(part, output):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), bench.Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    orders = [("new", "old", "again"), ("old", "again", "new"), ("again", "new", "old")]
    bench.solve(server.server_port, "old", REPEAT[part][-1])
    with open(output, "w") as out:
        for i in range(REPEATS):
            for craft in REPEAT[part]:
                for version in orders[i % 3]:
                    reply = bench.solve(server.server_port, version, craft)
                    out.write(json.dumps(dict(craft=craft, part=part, round=i, version=version, **reply, cpu=bench.cpu())) + "\n")
                    out.flush()
                    print(i, version, craft, reply["end"], [round(s, 3) for s in reply["seconds"]], flush=True)


def load(path):
    rows = collections.defaultdict(dict)
    for line in open(path):
        x = json.loads(line)
        rows[x["craft"], x["mode"], x["group"], x["recipe"]][x["version"]] = x
    return {k: r for k, r in rows.items() if len(r) == 2 and all(x["end"] == "finished" for x in r.values())}


def both(web, nat):
    seconds = lambda r, v: statistics.median(r[v]["seconds"])
    ratio = lambda r: seconds(r, "new") / seconds(r, "old") - 1
    keys = [k for k in web if k in nat and seconds(web[k], "old") >= 0.1]
    print(f"\n## Crafts of at least 0.1 s in Chrome that change in the same direction in both\n\n{len(keys)} crafts\n")
    print("| At least | slower in both | faster in both |\n|---|---|---|")
    for limit in (0.03, 0.05, 0.1):
        print(f"| {limit:.0%} | {sum(min(ratio(web[k]), ratio(nat[k])) >= limit for k in keys)} | {sum(max(ratio(web[k]), ratio(nat[k])) <= -limit for k in keys)} |")
    print("\n| Craft | Chrome old | new | native old | new |\n|---|---|---|---|---|")
    order = sorted(keys, key=lambda k: min(ratio(web[k]), ratio(nat[k])))[-12:][::-1]
    order += sorted(keys, key=lambda k: max(ratio(web[k]), ratio(nat[k])))[:12]
    for k in order:
        print(f"| `{solo.argument(k[0], k[1])}` {k[3]} | " + " | ".join(f"{seconds(r[k], v):.3f}" for r in (web, nat) for v in ("old", "new")) + " |")


def repeats(path):
    runs = collections.defaultdict(lambda: collections.defaultdict(dict))
    for line in open(path):
        x = json.loads(line)
        if x["seconds"]:
            runs[x["craft"], x["part"], x["cpu"]][x["round"]][x["version"]] = statistics.median(x["seconds"])
    print("\n## Repeated crafts in Chrome\n\n| Craft | CPU | rounds | old | new | new / old | slower in | copy / old | slower in |\n|---|---|---|---|---|---|---|---|---|")
    for (craft, _, cpu), rounds in runs.items():
        full = [r for r in rounds.values() if len(r) == 3]
        middle = lambda v: statistics.median(r[v] for r in full)
        cells = []
        for v in ("new", "again"):
            ratios = [r[v] / r["old"] for r in full]
            cells += [f"{100 * (statistics.median(ratios) - 1):+.2f}%", f"{sum(x > 1 for x in ratios)}"]
        print(f"| `{craft}` | {cpu} | {len(full)} | {middle('old'):.3f} | {middle('new'):.3f} | " + " | ".join(cells) + " |")


solo.plan = plan
if __name__ == "__main__":
    kind = sys.argv[1]
    if kind == "web":
        solo.SHARDS = int(sys.argv[3])
        solo.run(int(sys.argv[2]), SEED, sys.argv[4], ["new", "old"])
    elif kind == "native":
        native.main(int(sys.argv[2]), int(sys.argv[3]), SEED, sys.argv[4])
    elif kind == "repeat":
        repeat(int(sys.argv[2]), sys.argv[3])
    else:
        for path in sys.argv[2:4]:
            summary.summarize(path, SEED)
        both(load(sys.argv[2]), load(sys.argv[3]))
        repeats(sys.argv[4])
