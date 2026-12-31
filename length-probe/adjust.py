"""adjust.py <counts-*.jsonl ...>: two corrections of report.py.

1. Layer 0 has no moves to try, so it is left out of the avoidable cells and of all cells.
2. The stand-in fills whole tables. `narrow` takes off the instructions that the avoidable cells of its tables cost, as if
   the work were proportional to the cells. `narrow only` does the same without another table, so the difference is the
   effect of the additional tables."""
import collections, contextlib, io, sys
with contextlib.redirect_stdout(io.StringIO()):
    from report import GROUPS, groups, interval, replay, total_ratio, mean_ratio


def shares(log, kind, maker=None):
    """The part of the cells with work that a table for its last length does not need."""
    covers, tables, facts, _, most = replay(log)
    cells = avoid = 0
    for t in tables:
        c = covers[t.shape]
        for a, b in t.fills:
            for left in range(max(1, a // t.layer), b // t.layer):
                cells += t.layer
                if maker in (None, t.maker):
                    avoid += t.layer * (1 - c.width(left, max(t.last, left), kind) / (c.demand + 1))
    return avoid / cells if cells else 0, cells, avoid, facts, most


show = lambda pairs, f: "{:+.1f}% [{:+.1f}, {:+.1f}]".format(f(pairs), *interval(pairs, f))
for name, crafts in groups.items():
    print("##", name)
    stops = collections.Counter()
    for r in crafts:
        f = shares(r["runs"]["whole"]["log"], "top")[3]
        stops["no room in build"] += bool(f["built full"] and not f["built done"])
    print("  crafts:", dict(stops))
    for label, kind, maker in [("replaced, both", "range", "replace"), ("all, upper", "top", None), ("all, both", "range", None)]:
        pairs, parts, cells, avoid = [], [], 0, 0
        for r in crafts:
            x = r["runs"]["whole"]
            s, c, a, *_ = shares(x["log"], kind, maker)
            cells, avoid = cells + c, avoid + a
            i = x["instructions"]
            pairs.append((i["total"], i["total"] - s * i["extend"]))
            parts.append((s * i["extend"] / 1e9, r["craft"]))
        parts.sort(reverse=True)
        print(f"  {label}: {100 * avoid / cells:.1f}% of the cells; instructions {show(pairs, total_ratio)}, mean {show(pairs, mean_ratio)}; largest: {', '.join(f'{g:.2f} G {c}' for g, c in parts[:3])}")
    for size in ["top", "range"]:
        whole, narrow, only = [], [], []
        for r in crafts:
            a, x = r["runs"]["whole"], r["runs"][size]
            base = a["instructions"]
            saved = shares(a["log"], size)[0] * base["extend"]
            only.append((base["total"], base["total"] - saved))
            if x["same"]:
                whole.append((base["total"], base["total"]))
                narrow.append(only[-1])
            else:
                i = x["instructions"]
                new = i["total"] - i["covers"]
                whole.append((base["total"], new))
                narrow.append((base["total"], new - shares(x["log"], size)[0] * i["extend"]))
        extra = [(a[1], b[1]) for a, b in zip(only, narrow)]
        more = [(a, b) for a, b in extra if a != b]
        print(f"  {size}: stand-in {show(whole, total_ratio)}; narrow {show(narrow, total_ratio)}; narrow only {show(only, total_ratio)}; additional tables {show(extra, total_ratio)}, mean {show(extra, mean_ratio)}, faster by 2%: {sum(b < .98 * a for a, b in more)}, slower by 2%: {sum(b > 1.02 * a for a, b in more)}")
