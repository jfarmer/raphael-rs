"""compare_report.py <results-*.jsonl>: answers, time, instructions and peak memory of each version against the base, by group."""
import json, math, random, statistics as st, sys

rows = [json.loads(l) for p in sys.argv[1:] for l in open(p)]
rng = random.Random(1)
names = [n for n in rows[0]["runs"] if n not in ("base", "again")]
print(len(rows), "crafts;", {r["cpu"] for r in rows})
quality = lambda x: x["answer"]
for r in rows:
    first = r["runs"]["base"][0]
    for n, v in list(r["runs"].items()) + [("count " + n, [x]) for n, x in r["count"].items()]:
        for k in ["answer", "generated", "expanded", "cells", "actions"]:
            if any(x.get("failed") or x.get(k) != first.get(k) for x in v):
                print("  DIFFERENT", k, n, r["group"], r["craft"], first.get(k), "|", sorted({str(x.get(k)) for x in v}))


def interval(v, f):
    s = sorted(f(rng.choices(v, k=len(v))) for _ in range(2000))
    return f"[{s[50]:+.1f}, {s[1949]:+.1f}]"


total = lambda v: 100 * (sum(x[1] for x in v) / sum(x[0] for x in v) - 1)
mean = lambda v: 100 * (math.exp(st.mean(math.log(x[1] / x[0]) for x in v)) - 1)


def show(name, v, unit):
    a, b = sum(x[0] for x in v), sum(x[1] for x in v)
    print(f"   {name:8} {a:.3f} -> {b:.3f} {unit}, sum {total(v):+.1f}% {interval(v, total)}, mean of crafts {mean(v):+.1f}% {interval(v, mean)}")


time = lambda r, n: st.mean(x["seconds"] for x in r["runs"][n])
base = lambda r: (time(r, "base") + time(r, "again")) / 2
groups = list(dict.fromkeys(r["group"] for r in rows))
for g in groups:
    v = [r for r in rows if r["group"] == g]
    print(f"\n== {g}: {len(v)} crafts, {sum(r['passes'] > 0 for r in v)} with passes; time with 4 threads against the mean of both bases")
    for n in names:
        show(n, [(base(r), time(r, n)) for r in v], "s")
    show("again", [(time(r, "base"), time(r, "again")) for r in v], "s")
    for n in names[1:]:
        before = names[names.index(n) - 1]
    for n in names:
        ratios = sorted((time(r, n) / base(r) - 1, base(r), r["craft"]) for r in v)
        print(f"   {n}: fastest {ratios[0][0]:+.1%} ({ratios[0][1]:.3f} s), slowest {ratios[-1][0]:+.1%} ({ratios[-1][1]:.3f} s, {ratios[-1][2]})")
    peak = lambda r, n: max(x["peak"] for x in r["runs"][n]) / 2**20
    for n in names:
        show("peak " + n, [(peak(r, "base"), peak(r, n)) for r in v], "GiB")
    for n in names:
        w = [(r["count"]["base"]["instructions"] / 1e9, r["count"][n]["instructions"] / 1e9) for r in v if n in r["count"] and all(x.get("instructions") for x in r["count"].values())]
        if w:
            show("count " + n, w, f"G instructions ({len(w)} crafts)")
