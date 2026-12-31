"""ranges_report.py <ranges.jsonl.gz>: how many tables fit in 16 bits with one offset for each layer."""
import collections, gzip, json, statistics, sys

FACTORS = [1, 4, 16, 64, 256]
groups = collections.defaultdict(list)
crafts = 0
for line in gzip.open(sys.argv[1], "rt"):
    r = json.loads(line)
    crafts += 1
    free = {x.split()[1]: json.loads(x[x.index("["):])[1] == 0 for x in r["log"] if x.startswith("new")}
    for x in r["log"]:
        if x.startswith("ranges"):
            table = x.split()[1]
            for kind in [("first" if table == "0" else "later", r["group"]), ("first" if table == "0" else "later", "all")]:
                groups[kind].append(json.loads(x[x.index("["):]))
print(crafts, "crafts")
for (kind, group), ranges in sorted(groups.items()):
    for which, name in enumerate(["all values", "values that matter"]):
        factors = [r[which] / 65534 for r in ranges]
        fits = ", ".join(f"{f}: {100 * sum(x <= f for x in factors) / len(factors):.0f}%" for f in FACTORS)
        print(f"{kind} tables, {group}, {len(ranges)}, {name}: factor median {statistics.median(factors):.1f}, largest {max(factors):.1f}; fit with a factor of at most {fits}")
