"""chrome_report.py <results-*.jsonl>: base, new and base again in Chrome, by group."""
import json, math, random, statistics as st, sys

rows = [json.loads(l) for p in sys.argv[1:] for l in open(p)]
rng = random.Random(1)
crafts = {}
for r in rows:
    crafts.setdefault((r["group"], r["craft"]), {})[r["version"]] = r
print(len(crafts), "crafts;", {r["cpu"] for r in rows}, "; threads", {r["threads"] for r in rows})
good = []
for (g, c), v in crafts.items():
    if len(v) < 3 or any(x["end"] != "finished" for x in v.values()):
        print("  NOT FINISHED", g, c, {n: x["end"][:80] for n, x in v.items()})
        continue
    answers = {n: {a.split(",[")[0] for a in x["answers"]} for n, x in v.items()}
    if len(set.union(*answers.values())) != 1:
        print("  DIFFERENT ANSWER", g, c, answers)
    if len({tuple(s) for x in v.values() for s in x["stats"]}) != 1:
        print("  DIFFERENT WORK", g, c, {n: x["stats"] for n, x in v.items()})
    if len({a for x in v.values() for a in x["answers"]}) != 1:
        print("  another macro", g, c)
    good.append((g, c, v))


def interval(v, f):
    s = sorted(f(rng.choices(v, k=len(v))) for _ in range(4000))
    return f"[{s[100]:+.1f}, {s[3899]:+.1f}]"


total = lambda v: 100 * (sum(x[1] for x in v) / sum(x[0] for x in v) - 1)
mean = lambda v: 100 * (math.exp(st.mean(math.log(x[1] / x[0]) for x in v)) - 1)


def show(name, v, unit):
    a, b = sum(x[0] for x in v), sum(x[1] for x in v)
    print(f"   {name:18} {a:.3f} -> {b:.3f} {unit}, sum {total(v):+.1f}% {interval(v, total)}, mean of crafts {mean(v):+.1f}% {interval(v, mean)}")


for g in dict.fromkeys(g for g, _, _ in good):
    w = [(c, v) for h, c, v in good if h == g]
    print(f"\n== {g}: {len(w)} crafts")
    for solve in [0, 1]:
        t = lambda v, n: v[n]["seconds"][solve]
        both = lambda v: (t(v, "base") + t(v, "base-again")) / 2
        show(f"solve {solve + 1}, new", [(both(v), t(v, "new")) for _, v in w], "s")
        show(f"solve {solve + 1}, base again", [(t(v, "base"), t(v, "base-again")) for _, v in w], "s")
        if solve == 0:
            s = sorted((t(v, "new") / both(v) - 1, both(v), c) for c, v in w)
            for x in s[:2] + s[-3:]:
                print(f"      {x[0]:+.1%} of {x[1]:.3f} s {x[2]}")
    size = lambda v, n: v[n]["bytes"] / 2**30
    show("memory", [((size(v, "base") + size(v, "base-again")) / 2, size(v, "new")) for _, v in w], "GiB")
    print("   largest memory", *(f"{n} {max(size(v, n) for _, v in w):.2f}" for n in ["base", "base-again", "new"]), "; largest rise", max((size(v, "new") - size(v, "base"), c) for c, v in w))
