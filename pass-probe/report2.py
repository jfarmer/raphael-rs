"""report2.py <results-*.jsonl>: base against the patch: answers, labels taken back, instructions, time, peak memory, by group."""
import json, math, random, statistics as st, sys

rows = [json.loads(l) for p in sys.argv[1:] for l in open(p)]
rng = random.Random(1)
print(len(rows), "crafts")
keys = ["answer", "actions", "generated", "expanded", "cells"]
for r in rows:
    every = [x for v in r["runs"].values() for x in v] + list(r["count"].values())
    first = every[0]
    for k in keys:
        if any(x.get(k) != first.get(k) for x in every):
            print("  DIFFERENT", k, r["group"], r["craft"], sorted({str(x.get(k)) for x in every}))


def interval(v, f):
    s = sorted(f(rng.choices(v, k=len(v))) for _ in range(2000))
    return f"[{s[50]:+.2f}, {s[1949]:+.2f}]"


def show(name, pairs):
    """`pairs` has (base, new) of each craft."""
    total = lambda v: 100 * (sum(x[1] for x in v) / sum(x[0] for x in v) - 1)
    mean = lambda v: 100 * (math.exp(st.mean(math.log(x[1] / x[0]) for x in v)) - 1)
    a, b = sum(x[0] for x in pairs), sum(x[1] for x in pairs)
    print(f"   {name}: {len(pairs)} crafts, {a:.3f} -> {b:.3f} ({b-a:+.3f}), sum {total(pairs):+.2f}% {interval(pairs, total)}, mean {mean(pairs):+.2f}% {interval(pairs, mean)}")


for g in dict.fromkeys(r["group"] for r in rows):
    v = [r for r in rows if r["group"] == g]
    passes = [r for r in v if r["passes"]]
    print(g, len(v))
    if passes:
        taken = sum(r["runs"]["new"][0]["waiting_taken"] for r in passes)
        print(f"   taken back: {sum(r['waiting'] for r in passes)/1e6:.2f} -> {taken/1e6:.2f} M, runs taken {sum(r['runs']['new'][0]['runs_taken'] for r in passes)}, runs left {sum(r['runs']['new'][0]['runs_left'] for r in passes)}")
    counted = [(r["count"]["base"]["instructions"] / 1e9, r["count"]["new"]["instructions"] / 1e9) for r in passes if r["count"] and all(x.get("instructions") for x in r["count"].values())]
    if counted:
        show("G instructions", counted)
    time = lambda r, n: st.mean(x["seconds"] for x in r["runs"][n])
    for label, w in [("all", v), ("with passes", passes)]:
        if w:
            both = [(time(r, "base") + time(r, "again")) / 2 for r in w]
            show(f"seconds, {label}, new against both bases", [(b, time(r, "new")) for b, r in zip(both, w)])
            show(f"seconds, {label}, base again", [(time(r, "base"), time(r, "again")) for r in w])
    if passes:
        peak = lambda r, n: max(x["peak"] for x in r["runs"][n]) / 2**20
        show("peak GiB", [(peak(r, "base"), peak(r, "new")) for r in passes])
        print("   largest peak", max(peak(r, "base") for r in passes), max(peak(r, "new") for r in passes), "largest rise", max((peak(r, "new") - peak(r, "base"), r["craft"]) for r in passes))
        print("   slowest and fastest ratio", *[f"{t/b-1:+.1%} {b:.3f} s {c}" for t, b, c in (lambda s: [s[0], s[1], s[-2], s[-1]])(sorted(((time(r, "new"), (time(r, "base") + time(r, "again")) / 2, r["craft"]) for r in passes), key=lambda x: x[0] / x[1]))], sep="\n      ")
