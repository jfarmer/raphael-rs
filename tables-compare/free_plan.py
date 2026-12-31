"""free_plan.py <results.jsonl.gz>: the saving if the plan with fewer moves cost nothing: only the change of the fill counts.

Crafts with another number of cells or labels are left out, because another choice of prices changes their fill too."""
import collections, gzip, json, sys

groups = collections.defaultdict(list)
for line in gzip.open(sys.argv[1], "rt"):
    r = json.loads(line)
    a, b = r["count"]["base"], r["count"]["new"]
    groups[r["group"]].append((a, b, a["cells"] == b["cells"] and a["expanded"] == b["expanded"]))
for name, crafts in groups.items():
    same = [(a, b) for a, b, equal in crafts if equal]
    total = sum(a["instructions"] for a, _ in same)
    fill = [sum(x[i]["parts"]["fill"] for x in same) for i in (0, 1)]
    print(f"{name}: {len(same)} of {len(crafts)} crafts, {total / 1e9:.1f} G; fill {fill[0] / 1e9:.2f} -> {fill[1] / 1e9:.2f} G, {100 * (fill[1] - fill[0]) / total:+.1f}% of all instructions")
