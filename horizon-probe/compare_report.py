"""compare_report.py <compare-*.jsonl>...: the patch against the base."""
import json, math, random, sys
from statistics import median

rows = [json.loads(x) for p in sys.argv[1:] for x in open(p)]
print(len(rows), "crafts")
G = 1e9


def ci(pairs, f):
    rng = random.Random(1)
    v = sorted(f([pairs[rng.randrange(len(pairs))] for _ in pairs]) for _ in range(4000))
    return f"[{v[100]:+.1f}, {v[3899]:+.1f}]"


total = lambda s: 100 * sum(b for _, b in s) / sum(a for a, _ in s) - 100
ratio = lambda s: 100 * math.exp(sum(math.log(b / a) for a, b in s) / len(s)) - 100
wrong, other = [], {}
for g in ["full", "specialist", "below", "charges", "adversarial", "heavy"]:
    rs = [r for r in rows if r["group"] == g]
    for r in rs:
        solves = [r["count"]["base"], r["count"]["new"]] + r["runs"]["base"] + r["runs"]["new"] + r["runs"]["again"]
        if len({x["answer"] for x in solves}) != 1:
            wrong.append((r["craft"], [x["answer"] for x in solves]))
        r["other"] = r["count"]["base"].get("actions") != r["count"]["new"].get("actions")
        same = lambda xs: len({(x.get("expanded"), x.get("cells"), x.get("actions")) for x in xs}) == 1
        if not same(r["runs"]["base"] + r["runs"]["again"] + [r["count"]["base"]]) or not same(r["runs"]["new"] + [r["count"]["new"]]):
            print("work differs between runs:", r["craft"])
    pick = lambda a, k: [(r["count"]["base"][k], r["count"][a][k]) for r in rs]
    i, l, c, n = (pick("new", k) for k in ("instructions", "expanded", "cells", "generated"))
    t = [(median(x["seconds"] for x in r["runs"]["base"] + r["runs"]["again"]), median(x["seconds"] for x in r["runs"]["new"])) for r in rs]
    noise = [(median(x["seconds"] for x in r["runs"]["base"]), median(x["seconds"] for x in r["runs"]["again"])) for r in rs]
    m = [(median(x["peak"] for x in r["runs"]["base"] + r["runs"]["again"]) / 1024, median(x["peak"] for x in r["runs"]["new"]) / 1024) for r in rs]
    s = lambda p, scale=1: f"{sum(a for a, _ in p) / scale:.2f} -> {sum(b for _, b in p) / scale:.2f}"
    print(f"\n{g}: other actions {sum(r['other'] for r in rs)} of {len(rs)}")
    print(f"  instructions {s(i, G)} G, {total(i):+.1f}% {ci(i, total)}, mean ratio {ratio(i):+.1f}% {ci(i, ratio)}, worst {max(100 * b / a - 100 for a, b in i):+.1f}%, best {min(100 * b / a - 100 for a, b in i):+.1f}%")
    for name, k in [("first-level", "first"), ("last-level", "last")]:
        misses = pick("new", k)
        print(f"  {name} data misses {s(misses, 1e6)} M, {total(misses):+.1f}% {ci(misses, total)}")
    print(f"  labels expanded {s(l, 1e6)} M {total(l):+.1f}%, generated {s(n, 1e6)} M {total(n):+.1f}%, cells {s(c, 1e6)} M {total(c):+.1f}%")
    print(f"  time {s(t)} s, {total(t):+.1f}% {ci(t, total)}, mean ratio {ratio(t):+.1f}% {ci(t, ratio)}; base against itself {total(noise):+.1f}% {ci(noise, total)}, mean ratio {ratio(noise):+.1f}% {ci(noise, ratio)}")
    print(f"  peak {max(a for a, _ in m):.0f} -> {max(b for _, b in m):.0f} MiB at most, median change {median(b - a for a, b in m):+.1f} MiB, largest {max(b - a for a, b in m):+.0f}, smallest {min(b - a for a, b in m):+.0f}")
    slow = sorted(((b - a, r["craft"], a, b) for (a, b), r in zip(t, rs)), reverse=True)
    print("  most seconds added:", [(c, f"{a:.2f} -> {b:.2f}") for _, c, a, b in slow[:2]], "saved:", [(c, f"{a:.2f} -> {b:.2f}") for _, c, a, b in slow[-2:]])
print("\nwrong answers:", wrong)
