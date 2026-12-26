"""Counts the crafts without Heart and Soul where Horizon compiles its graph a second time, and times that graph.

count.py run <shard> <shards> <output>, count.py report <results>...
Takes all crafts of `crafts.csv`. The specialist crafts are solved with Quick Innovation alone.
"""
import csv, json, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "web-bench"))
import native

if sys.argv[1] == "run":
    crafts = []
    for x in csv.DictReader(open(HERE.parent / "web-bench/crafts.csv")):
        *stats, mask = x["craft"].split(",")
        crafts.append((x["recipe"], ",".join([*stats, "2" if mask == "3" else mask, "0", "0", "0"])))
    with open(sys.argv[4], "w") as out:
        for recipe, craft in crafts[int(sys.argv[2])::int(sys.argv[3])]:
            out.write(json.dumps(dict(recipe=recipe, craft=craft) | native.solve("new", craft)) + "\n")
else:
    rows = [json.loads(line) for path in sys.argv[2:] for line in open(path)]
    print("| Specialist actions | crafts | not finished | second graph | its time, s | all time, s | share |\n|---|---|---|---|---|---|---|")
    for mask, name in (("0", "none"), ("2", "Quick Innovation")):
        mine = [x for x in rows if x["craft"].split(",")[8] == mask]
        done = [x for x in mine if x["end"] == "finished"]
        assert not any("second_graph_heart" in x["timers"] for x in done)
        second = [x for x in done if "second_graph_no_heart" in x["timers"]]
        a, b = sum(x["timers"]["second_graph_no_heart"] for x in second), sum(x["seconds"] for x in done)
        print(f"| {name} | {len(mine)} | {len(mine) - len(done)} | {len(second)} | {a:.3f} | {b:.1f} | {100 * a / b:.2f}% |")
        print()
        for x in sorted(second, key=lambda x: -x["timers"]["second_graph_no_heart"])[:8]:
            print(f"- `{x['craft']}` {x['recipe']}: {1000 * x['timers']['second_graph_no_heart']:.1f} ms of {x['seconds']:.2f} s")
        print()
