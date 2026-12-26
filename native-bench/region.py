"""Finds where Horizon compiles its graph a second time without need, and what that costs.

region.py run <shard> <shards> <output>, region.py report <results>...

The second graph is compiled if nodes * columns of the first exceeds a limit, or if it has over 24,000 nodes
(shown as 0). `classes` has one easy craft for
each set of actions and modes, because the nodes depend only on those. `sweep` varies the crafts around the limit.
"""
import itertools, json, statistics, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "web-bench"))
import native

BASE = 250
LIMIT = (1300 << 20) // 4 // 124


def craft(cp, dur, progress, quality, level, charges, mask, adversarial, backload):
    return f"{cp},{dur},{progress * BASE},{quality * BASE},{BASE},{BASE},{level},{charges},{mask},{adversarial},{backload},0"


def crafts():
    for level, charges, mask, adversarial, backload in itertools.product((80, 90, 100), (0, 1, 3), (0, 1, 2, 3), (0, 1), (0, 1)):
        yield "classes", craft(200, 40, 5, 5, level, charges, mask, adversarial, backload)
    for charges, mask, adversarial, progress, quality, cp, dur in itertools.product(
            (0, 1, 3), (0, 2), (0, 1), (10, 20, 30, 45, 60, 90, 130), (20, 60), (450, 650), (35, 70)):
        yield "sweep", craft(cp, dur, progress, quality, 100, charges, mask, adversarial, 0)


def report(rows):
    for x in rows:
        x["values"] = [int(v) for v in x["craft"].split(",")]
        x["second"] = sum(v for k, v in x.get("timers", {}).items() if k.startswith("second_graph"))
        x["key"] = tuple(x["values"][i] for i in (6, 7, 8, 9, 10))
    print("| level | charges | specialist | adversarial | backload | nodes | first graph, ms | progress / base at the limit |\n|---|---|---|---|---|---|---|---|")
    classes = {}
    for x in sorted((x for x in rows if x["part"] == "classes"), key=lambda x: x["key"]):
        t = x["timers"]
        nodes = int(t.get("nodes", 0))
        classes[x["key"]] = nodes
        print("| " + " | ".join(map(str, x["key"])) + f" | {nodes} | {1000 * t.get('first_graph', 0):.1f} | {LIMIT / nodes * 0.15 if nodes else 0:.0f} |")
    sweep = [x for x in rows if x["part"] == "sweep"]
    print("\nnodes that differ from those of the class:", sum(int(x["timers"].get("nodes", 0)) != classes[x["key"]] for x in sweep))
    print("wrong prediction of the trigger:", sum(("nodes" not in x["timers"] or x["timers"]["nodes"] * x["timers"]["columns"] > LIMIT) != (x["second"] > 0) for x in sweep))
    print("ends:", {e: sum(x["end"] == e for x in sweep) for e in {x["end"] for x in sweep}})
    print("\n| charges | specialist | adversarial | crafts | second graph | median ms | most ms | median share | largest share |\n|---|---|---|---|---|---|---|---|---|")
    for key in sorted({x["key"] for x in sweep}):
        mine = [x for x in sweep if x["key"] == key]
        second = [x for x in mine if x["second"]]
        if second:
            ms, share = [1000 * x["second"] for x in second], [100 * x["second"] / x["seconds"] for x in second]
            cells = f"{statistics.median(ms):.1f} | {max(ms):.1f} | {statistics.median(share):.1f}% | {max(share):.1f}%"
        else:
            cells = "| | |"
        print(f"| {key[1]} | {key[2]} | {key[3]} | {len(mine)} | {len(second)} | {cells} |")
    for name, order in (("Most time", lambda x: x["second"]), ("Largest share", lambda x: x["second"] / x["seconds"])):
        print(f"\n{name}\n")
        for x in sorted((x for x in sweep if x["second"]), key=order, reverse=True)[:8]:
            print(f"- `{x['craft']}`: {1000 * x['second']:.1f} ms of {x['seconds']:.3f} s, {x['answer']}")


if sys.argv[1] == "run":
    with open(sys.argv[4], "w") as out:
        for part, x in list(crafts())[int(sys.argv[2])::int(sys.argv[3])]:
            out.write(json.dumps(dict(part=part, craft=x) | native.solve("new", x)) + "\n")
            out.flush()
else:
    report([json.loads(line) for path in sys.argv[2:] for line in open(path)])
