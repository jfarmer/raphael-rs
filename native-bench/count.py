"""Counts the crafts where Horizon compiles its graph a second time, and times that graph.

count.py run <shard> <shards> <output>, count.py report <results>...
Takes the crafts of `solo.py` that are not in `crafts.csv` or have another mode. The specialist crafts are
solved a second time without Heart and Soul.
"""
import csv, json, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "web-bench"))
import native, solo

if sys.argv[1] == "run":
    catalog = {x["craft"] for x in csv.DictReader(open(HERE.parent / "web-bench/crafts.csv"))}
    crafts = set()
    for _, _, craft, mode in solo.plan("final"):
        if mode or craft not in catalog:
            values = solo.argument(craft, mode).split(",")
            crafts.add(",".join(values))
            values[8] = str(int(values[8]) & ~1)
            crafts.add(",".join(values))
    with open(sys.argv[4], "w") as out:
        for craft in sorted(crafts)[int(sys.argv[2])::int(sys.argv[3])]:
            out.write(json.dumps(dict(craft=craft) | native.solve("new", craft)) + "\n")
else:
    rows = [json.loads(line) for path in sys.argv[2:] for line in open(path)]
    print("| Heart and Soul | crafts | not finished | second graph | its time, s | all time, s |\n|---|---|---|---|---|---|")
    lists = []
    for heart, name in ((1, "allowed"), (0, "not allowed")):
        mine = [x for x in rows if int(x["craft"].split(",")[8]) & 1 == heart]
        time = lambda x: sum(v for k, v in x.get("timers", {}).items() if k.startswith("second_graph"))
        second = sorted((x for x in mine if time(x)), key=time, reverse=True)
        print(f"| {name} | {len(mine)} | {sum(x['end'] != 'finished' for x in mine)} | {len(second)} | {sum(map(time, second)):.3f} | {sum(x.get('seconds', 0) for x in mine):.1f} |")
        lists += second
    print()
    for x in lists:
        print(f"- `{x['craft']}`: {1000 * time(x):.1f} ms of {x['seconds']:.2f} s")
