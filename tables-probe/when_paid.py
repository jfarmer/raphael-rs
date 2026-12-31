"""when_paid.py <counts.jsonl.gz>: calculates a rule that adds the tables after the first one only when the search has cost as much.

A craft starts with one table. If its search and the filling of Contour's bound cost less than the later tables of the base,
the solve costs as much as with one table. If not, it costs as much as the base plus the search that was paid until then,
because the labels are searched again in the worst case. This is a calculation from whole solves, not a run of the rule."""
import collections, gzip, json, random, statistics, sys

rows = [json.loads(line) for line in gzip.open(sys.argv[1], "rt")]
groups = collections.defaultdict(list)
for r in rows:
    base = r["runs"]["base"]["instructions"]
    one = r["runs"].get("most 1")
    new = base["total"]
    kind = "one table"
    if one:
        later = base["second"] + base["third"] + base["later"]
        counts = one.get("instructions")
        # A run that was stopped or too slow to count had more search than the tables cost.
        search = counts["length"] + counts["contour"] if counts else later
        new, kind = (counts["total"], "never bought") if search < later else (base["total"] + later, "bought later")
    groups[r["group"]].append((base["total"], new, kind))
for name, crafts in groups.items():
    a, b = sum(c[0] for c in crafts), sum(c[1] for c in crafts)
    rng = random.Random(1)
    ratios = sorted((lambda s: sum(c[1] for c in s) / sum(c[0] for c in s) - 1)(rng.choices(crafts, k=len(crafts))) for _ in range(2000))
    mean = statistics.geometric_mean([c[1] / c[0] for c in crafts])
    print(f"{name}: {a / 1e9:.1f} -> {b / 1e9:.1f} G, {100 * (b / a - 1):+.1f}% [{100 * ratios[50]:+.1f}, {100 * ratios[1949]:+.1f}], mean ratio {100 * (mean - 1):+.1f}%", dict(collections.Counter(c[2] for c in crafts)))
