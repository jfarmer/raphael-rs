"""summary.py <seed> <results>...: compares the versions `new` and `old` in each file, in Markdown.

Reads the results of `native.py` and of `web-bench/solo.py`. `seed` is the seed of both.
"""
import json, statistics, sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "web-bench"))
import solo

HORIZONS = (1, 5, 30)
GIB = 2**30


def percentile(values, p):
    values = sorted(values)
    at = (len(values) - 1) * p
    low = int(at)
    return values[low] + (values[min(low + 1, len(values) - 1)] - values[low]) * (at - low)


def median(row, metric):
    # A solve that was stopped has no time of its own, but it ran for at least the 60 s limit.
    if row["end"] == "stopped":
        return max(row[metric][-1:] or [60]) if metric == "seconds" else None
    return statistics.median(row[metric])


def table(title, pairs, metric, unit):
    timed = [(k, median(old, metric), median(new, metric)) for k, old, new in pairs]
    timed = [(k, a, b) for k, a, b in timed if a is not None and b is not None]
    print(f"\n### {title}, {len(timed)} crafts\n\n| | old | new | change |\n|---|---|---|---|")
    for name, p in (("median", 0.5), ("p90", 0.9), ("p99", 0.99), ("most", 1)):
        a, b = (percentile([x[i] for x in timed], p) for i in (1, 2))
        print(f"| {name} | {a:.3f} | {b:.3f} | {100 * (b / a - 1):+.1f}% |")
    a, b = (sum(x[i] for x in timed) for i in (1, 2))
    print(f"| total | {a:.1f} | {b:.1f} | {100 * (b / a - 1):+.1f}% |")
    ratios = [b / a for _, a, b in timed if a > 0]
    print(f"\nGeometric mean of new / old: {statistics.geometric_mean([r for r in ratios if r > 0]):.4f}\n")
    print(f"| Capped at | mean old | mean new | added | saved | crossed up | crossed down |\n|---|---|---|---|---|---|---|")
    for h in HORIZONS:
        change = [min(b, h) - min(a, h) for _, a, b in timed]
        mean = statistics.mean
        print(f"| {h} {unit} | {mean(min(a, h) for _, a, _ in timed):.4f} | {mean(min(b, h) for _, _, b in timed):.4f} "
              f"| {mean(max(d, 0) for d in change):.4f} | {mean(max(-d, 0) for d in change):.4f} "
              f"| {sum(a <= h < b for _, a, b in timed)} | {sum(b <= h < a for _, a, b in timed)} |")
    timed.sort(key=lambda x: x[2] - x[1])
    print("\n| Largest changes | old | new |\n|---|---|---|")
    for k, a, b in timed[:6] + timed[-6:][::-1]:
        print(f"| `{solo.argument(k[2], k[1])}` | {a:.3f} | {b:.3f} |")


def summarize(path, seed):
    rows = {}
    for line in open(path):
        x = json.loads(line)
        rows.setdefault((x["group"], x["mode"], x["craft"], x["recipe"]), {})[x["version"]] = x
    expected = {(g, m, c, r) for g, r, c, m in solo.plan(seed)}
    pairs = [(k, r["old"], r["new"]) for k, r in rows.items() if "old" in r and "new" in r]
    print(f"\n## {Path(path).stem}\n\n{len(pairs)} of {len(expected)} crafts have both results.")
    for k in expected - {k for k, _, _ in pairs}:
        print(f"- missing: `{solo.argument(k[2], k[1])}`")
    ends = [(k, old["end"], new["end"]) for k, old, new in pairs if {old["end"], new["end"]} != {"finished"}]
    print(f"\nCrafts that did not finish in one version or both: {len(ends)}")
    for k, old, new in ends:
        print(f"- `{solo.argument(k[2], k[1])}`: old {old[:80]!r}, new {new[:80]!r}")
    usable = [p for p in pairs if all(x["end"] in ("finished", "stopped") for x in p[1:])]
    finished = [p for p in pairs if all(x["end"] == "finished" for x in p[1:])]
    answers = [k for k, old, new in finished if len(set(old["answers"] + new["answers"])) != 1]
    print(f"\nCrafts whose answers differ between versions or repeats: {len(answers)}" + "".join(f"\n- `{solo.argument(k[2], k[1])}`" for k in answers))
    work = "work" if "work" in pairs[0][1] else "labels"
    first = lambda row: row[work][0] if work == "work" else row[work]
    other = [k for k, old, new in finished if first(old) != first(new)]
    print(f"\nCrafts whose {'four work counts' if work == 'work' else 'expanded labels'} differ: {len(other)}" + "".join(f"\n- `{solo.argument(k[2], k[1])}`" for k in other))
    table("Elapsed seconds", usable, "seconds", "s")
    if "cpu_seconds" in pairs[0][1]:
        table("CPU seconds of all threads", usable, "cpu_seconds", "s")
    memory = [(k, old["bytes"], new["bytes"]) for k, old, new in usable if old["bytes"] and new["bytes"]]
    print("\n### Peak memory in GiB\n\n| | old | new |\n|---|---|---|")
    for name, p in (("median", 0.5), ("p90", 0.9), ("p99", 0.99), ("most", 1)):
        print(f"| {name} | " + " | ".join(f"{percentile([x[i] for x in memory], p) / GIB:.3f}" for i in (1, 2)) + " |")
    for limit in (3, 3.5):
        print(f"\nAt {limit} GiB or more: old {sum(a >= limit * GIB for _, a, _ in memory)}, new {sum(b >= limit * GIB for _, _, b in memory)}")
    memory.sort(key=lambda x: x[2] - x[1])
    print("\n| Largest changes | old | new |\n|---|---|---|")
    for k, a, b in memory[:3] + memory[-3:][::-1]:
        print(f"| `{solo.argument(k[2], k[1])}` | {a / GIB:.3f} | {b / GIB:.3f} |")


if __name__ == "__main__":
    for path in sys.argv[2:]:
        summarize(path, sys.argv[1])
