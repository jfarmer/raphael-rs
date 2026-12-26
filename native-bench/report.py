"""report.py <results>: for each version, the crafts that only stock solves and the crafts on which Tropical is behind."""
import json, sys

rows = [json.loads(line) for line in open(sys.argv[1])]


def cell(x):
    return f"{x['seconds']:.2f} s, {x['bytes'] / 2**30:.2f} GiB" + ("" if x["end"] == "finished" else f" ({x['end']})")


def table(title, shown):
    print(f"{title}\n\n| Recipe | Craft | Gear, specialist | Tropical | Stock | Ratio |\n|---|---|---|---|---|---|")
    for r in shown:
        print(f"| {'/'.join(map(str, r['recipe'][:3]))} | `{r['craft']}` | {'/'.join(map(str, r['gear']))}, {'yes' if r['specialist'] else 'no'} "
              f"| {cell(r['tropical'])} | {cell(r['stock'])} | {r['ratio']:.2f} |")
    print()


for program in ("new", "old"):
    mine = [r for r in rows if r["program"] == program]
    if not mine:
        continue
    both = [r for r in mine if r["tropical"]["end"] == r["stock"]["end"] == "finished"]
    lost, behind = [r for r in mine if r["lost"]], sorted((r for r in both if r["ratio"] > 1), key=lambda r: -r["tropical"]["seconds"])
    crashed = [r["craft"] for r in mine if "crashed" in r["tropical"]["end"] + r["stock"]["end"]]
    differ = [r["craft"] for r in both if r["tropical"]["answer"] != r["stock"]["answer"]]
    print(f"## {program}: {len(mine)} crafts\n\nOnly stock solves: {len(lost)}. Tropical failed: {sum(r['tropical']['end'] != 'finished' for r in mine)}. "
          f"Both finished: {len(both)}, Tropical behind on {len(behind)}. Different answers: {len(differ)} {differ}. Crashed: {crashed}\n")
    table("Only stock solves", lost[:20])
    table("Tropical behind, slowest first", behind[:20])
    top = {}
    for r in sorted(both, key=lambda r: r["ratio"]):
        top[tuple(r["recipe"])] = r
    table("Highest ratio for each recipe", sorted(top.values(), key=lambda r: -r["ratio"]))
