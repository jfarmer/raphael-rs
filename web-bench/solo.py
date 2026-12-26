"""Measures Tropical in headless Chrome, without the stock solver.

solo.py run <shard> <seed> <output> <version>...: solves the shard's crafts with each version in `site`.
solo.py report <results> <seed> <version>...: prints a Markdown report. The first version is the new one.

The hard and random crafts are the same in every run: the bellwethers from `crafts.csv`, some hard
adversarial crafts, both of these with backloaded progress, and random crafts in normal and adversarial
mode. `weak_crafts.csv` has level 100 crafters in old gear: some cannot finish the recipe, and some cannot reach the quality that they require.
`required_crafts.csv` has random crafts that require full quality, where Horizon needs over four lengths or a large search. The seed draws the fresh crafts, which are other random crafts, also with backloaded progress. Runners have different CPUs, so compare times only between versions of one
run. Labels and memory of the hard and random crafts can be compared between runs.
"""
import csv, http.server, json, os, random, statistics, sys, threading

import bench

SHARDS = 6
RANDOM_CRAFTS = 48
FRESH_CRAFTS = 48
ADVERSARIAL = [
    "501,70,6000,11000,250,300,100,0,3", "649,70,7000,14000,250,300,100,0,3", "301,40,3000,4000,250,300,100,0,3",
    "378,60,890,1363,45,33,100,3,3", "354,20,62955,26138,2372,284,100,3,3", "372,35,15950,9611,275,275,100,0,7",
]
# These take several seconds with backloaded progress, or most of their labels can gain no more quality.
BACKLOAD_ADVERSARIAL = [
    "677,40,12013,17612,321,307,100,3,3", "579,80,3154,18247,148,318,100,3,1", "274,60,7265,5426,265,208,100,3,3",
    "585,80,8655,26151,310,314,100,0,3", "390,40,9770,11212,220,138,100,1,3",
]
# A mode is a sum of these.
ADVERSARIAL_MODE, BACKLOAD_MODE, REQUIRED_MODE = 1, 2, 4
MODES = {0: "normal", 1: "adversarial", 2: "backload", 3: "adversarial, backload", 4: "quality required", 5: "adversarial, quality required",
         6: "backload, quality required", 7: "adversarial, backload, quality required"}


WITHOUT_TABLE = [("hard", "", "1125,105,13214,18495,281,269,100,3,3", 3),
    ("hard", "", "1482,70,15516,24412,350,394,100,3,2", 3),
    ("hard", "", "1098,75,10510,33255,252,294,100,3,3", 1),
    ("hard", "", "1038,85,12632,31375,213,382,100,3,0", 7),
    ("hard", "", "937,80,15210,15519,274,341,100,3,1", 1),
    ("hard", "", "873,90,11750,19743,238,201,100,3,2", 7),
    ("hard", "", "1341,90,16660,28758,357,252,100,3,1", 5),
    ("hard", "", "1361,60,20582,23714,376,282,100,3,3", 7),
    ("hard", "", "1144,95,15175,34672,264,299,100,3,0", 3),
    ("hard", "", "1396,90,19293,44219,335,395,100,3,0", 1),
    ("hard", "", "1443,50,21861,10388,384,210,100,3,1", 3),
    ("hard", "", "707,55,13697,17131,279,382,100,3,3", 7),
    ("hard", "", "1267,60,8632,28692,204,262,100,3,2", 3),
    ("hard", "", "803,50,14485,42910,292,368,100,3,2", 1),
    ("hard", "", "1053,70,10943,21494,215,214,100,3,2", 5),
    ("hard", "", "1239,45,6654,19144,224,271,100,3,2", 3),
    ("hard", "", "1196,60,18754,10551,394,223,100,3,3", 1),
    ("hard", "", "1269,50,13989,17217,256,302,100,3,1", 1),
    ("hard", "", "1396,90,19293,44219,335,395,100,3,0", 5),
    ("hard", "", "1018,40,13354,23774,238,300,100,3,3", 5),
    ("hard", "", "1024,55,18056,30377,365,292,100,3,0", 3),
    ("hard", "", "1138,75,13038,28161,302,266,100,3,0", 1),
    ("hard", "", "993,60,11810,27307,235,328,100,3,1", 3),
    ("hard", "", "1297,45,20037,11028,380,242,100,3,2", 3),
    ("hard", "", "1450,55,9439,19063,240,304,100,3,2", 7),
    ("hard", "", "1198,50,8102,29310,248,291,100,3,2", 7),
    ("hard", "", "1253,55,12923,28749,251,326,100,3,3", 7),
    ("hard", "", "1112,60,8396,14816,205,238,100,3,2", 7),
    ("hard", "", "961,80,16501,23875,313,255,100,3,3", 7),
    ("hard", "", "1213,80,16354,22156,296,361,100,3,2", 7),
    ("hard", "", "789,50,19455,32021,335,300,100,3,3", 3),
    ("hard", "", "1068,65,13749,19041,273,258,100,3,1", 7),
    ("hard", "", "1302,65,12957,23729,332,230,100,3,3", 5),
    ("hard", "", "1028,65,12548,20789,264,223,100,3,3", 7),
    ("hard", "", "1233,105,11797,26093,263,284,100,3,2", 3),
    ("hard", "", "1443,50,21861,10388,384,210,100,3,1", 7),
    ("hard", "", "758,70,16921,14159,284,263,100,3,0", 3),
    ("hard", "", "1150,55,17264,43358,395,384,100,3,0", 3),
    ("hard", "", "874,40,17329,28026,294,344,100,3,1", 3),
    ("hard", "", "968,60,19897,17253,338,292,100,3,1", 7),
    ("hard", "", "1053,70,10943,21494,215,214,100,3,2", 1),
    ("hard", "", "1037,55,17830,27821,351,385,100,3,0", 7)]


def argument(craft, mode):
    return f"{craft},{mode & 1},{mode >> 1 & 1},{mode >> 2}"


def plan(seed):
    crafts = list(csv.DictReader(open(bench.HERE / "crafts.csv")))
    out = [("hard", x["recipe"], x["craft"], 0) for x in crafts if x["bellwether"]]
    out += [("hard", "", craft, ADVERSARIAL_MODE) for craft in ADVERSARIAL]
    out += [(group, recipe, craft, mode + BACKLOAD_MODE) for group, recipe, craft, mode in out]
    out += [("hard", "", craft, ADVERSARIAL_MODE + BACKLOAD_MODE) for craft in BACKLOAD_ADVERSARIAL]
    fixed = random.Random(0).sample(crafts, RANDOM_CRAFTS)
    others = [x for x in crafts if x not in fixed and not x["bellwether"]]
    fresh = random.Random(seed).sample(others, FRESH_CRAFTS)
    for group, drawn, modes in (("random", fixed, (0, 1)), ("fresh", fresh, (0, 1, 2))):
        for x in drawn:
            out += [(group, x["recipe"], x["craft"], mode) for mode in modes]
    for i, x in enumerate(csv.DictReader(open(bench.HERE / "weak_crafts.csv"))):
        required = REQUIRED_MODE if x["group"] == "cannot reach quality" else 0
        out.append((x["group"], x["crafter"], x["craft"], required + i % 2))
    for x in csv.DictReader(open(bench.HERE / "required_crafts.csv")):
        out.append((f"required, {x['answer']}", "", x["craft"], int(x["mode"])))
    # The crafts without a table that the old version solves within a minute.
    solved = ("937,80,15210,", "1125,105,", "1450,55,", "1482,70,", "1213,80,", "1233,105,", "1297,45,", "1443,50,")
    return out + [x for x in WITHOUT_TABLE if x[2].startswith(solved)]


def run(shard, seed, output, versions):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), bench.Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    mine = plan(seed)[shard::SHARDS]
    # The first start of Chrome on a machine is slow, so its result is not kept.
    bench.solve(server.server_port, versions[0], mine[0][2])
    with open(output, "w") as out:
        for i, (group, recipe, craft, mode) in enumerate(mine):
            for version in versions if i % 2 else versions[::-1]:
                reply = bench.solve(server.server_port, version, argument(craft, mode))
                row = dict(group=group, recipe=recipe, craft=craft, mode=mode, version=version, **reply, cpu=bench.cpu(), cpus=os.cpu_count())
                out.write(json.dumps(row) + "\n")
                out.flush()
                print(f"{i + 1}/{len(mine)} {version} {argument(craft, mode)}: {reply['end']} {[round(s, 3) for s in reply['seconds']]}", flush=True)


def report(results, seed, versions):
    rows = {}
    for line in open(results):
        x = json.loads(line)
        x["time"] = statistics.median(x["seconds"]) if x["seconds"] else None
        rows.setdefault((x["group"], x["mode"], x["craft"], x["recipe"]), {})[x["version"]] = x
    expected = {(g, m, c, r) for g, r, c, m in plan(seed)}
    print(f"# Tropical in Chrome\n\n{len(rows)} of {len(expected)} crafts have results. Times are medians in seconds. The seed of the fresh crafts is {seed}.\n")
    print("| Crafts | Version | Finished | Total time | Labels | Highest memory |\n|---|---|---|---|---|---|")
    for group in ("hard", "random", "fresh", "cannot finish", "cannot reach quality", "required, no solution", "required, solution"):
        for mode, name in MODES.items():
            both = [r for k, r in rows.items() if k[:2] == (group, mode)]
            if not both:
                continue
            # Totals count only the crafts that every version finished.
            done = [r for r in both if all(v in r and r[v]["end"] == "finished" for v in versions)]
            for v in versions:
                finished = sum(v in r and r[v]["end"] == "finished" for r in both)
                time, labels = sum(r[v]["time"] for r in done), sum(r[v]["labels"] for r in done)
                memory = max((r[v]["bytes"] for r in done), default=0) / 2**30
                print(f"| {group}, {name} | {v} | {finished} of {len(both)} | {time:.2f} | {labels:,} | {memory:.2f} GiB |")
    if len(versions) == 2:
        new, old = versions
        pairs = [(k, r[new], r[old]) for k, r in rows.items() if new in r and old in r]
        wrong = [k for k, a, b in pairs if a["answers"][:1] != b["answers"][:1]]
        print(f"\nAnswers that differ: {len(wrong)}" + "".join(f"\n- `{argument(k[2], k[1])}`" for k in wrong))
        timed = sorted(((a["time"] - b["time"], k, a, b) for k, a, b in pairs if a["time"] and b["time"]), key=lambda x: x[0])
        print("\n## Largest changes\n\n| Craft | Old | New | Labels | Memory |\n|---|---|---|---|---|")
        for _, k, a, b in timed[:8] + timed[-8:]:
            print(f"| `{argument(k[2], k[1])}` {k[3]} | {b['time']:.3f} | {a['time']:.3f} | {b['labels']:,} → {a['labels']:,} | {b['bytes'] / 2**30:.2f} → {a['bytes'] / 2**30:.2f} GiB |")
    print("\n## Hard crafts\n\n| Craft | Version | Answer | Time | Labels | Memory | End |\n|---|---|---|---|---|---|---|")
    for k, r in rows.items():
        for v in versions:
            if k[0] == "hard" and v in r:
                x = r[v]
                time = "" if x["time"] is None else f"{x['time']:.2f}"
                print(f"| `{argument(k[2], k[1])}` {k[3]} | {v} | {(x['answers'] or [''])[0]} | {time} | {x['labels'] or 0:,} | {(x['bytes'] or 0) / 2**30:.2f} GiB | {x['end'][:60]} |")


if __name__ == "__main__":
    if sys.argv[1] == "run":
        run(int(sys.argv[2]), sys.argv[3], sys.argv[4], sys.argv[5:])
    else:
        report(sys.argv[2], sys.argv[3], sys.argv[4:])
