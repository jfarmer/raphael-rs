"""report.py <results-*.jsonl ...>: compares the base with the new version for each group.

A craft's time is the median of its three rounds. Intervals are 95% intervals from drawing the crafts again."""
import collections, json, random, statistics, sys

GROUPS = {"full": "Full quality", "specialist": "Specialist", "below": "Below full quality", "charges": "Charges", "adversarial": "Adversarial", "three tables": "Three or more tables", "slowest tenth": "Slowest tenth"}
rows = [json.loads(line) for path in sys.argv[1:] for line in open(path)]


def interval(pairs, statistic):
    rng = random.Random(1)
    values = sorted(statistic(rng.choices(pairs, k=len(pairs))) for _ in range(4000))
    return f"{100 * statistic(pairs):+.1f}% [{100 * values[100]:+.1f}, {100 * values[3899]:+.1f}]"


total = lambda pairs: sum(b for _, b in pairs) / sum(a for a, _ in pairs) - 1
mean = lambda pairs: statistics.geometric_mean([b / a for a, b in pairs]) - 1
print(len(rows), "crafts;", collections.Counter(r["cpu"] for r in rows))
runs = lambda r: [run for name in r["runs"] for run in r["runs"][name]] + [r["count"][name] for name in r["count"]]
print("answers that differ:", [r["craft"] for r in rows if len({run["answer"] for run in runs(r)}) > 1])
macros = [r["craft"] for r in rows if r["count"]["base"].get("actions") != r["count"]["new"].get("actions")]
print("other macros with the same answer:", len(macros), macros)
print("other macros between two runs of the base:", sum(len({run.get("actions") for run in r["runs"]["base"] + r["runs"]["again"]}) > 1 for r in rows))
labels = [r for r in rows if r["count"]["base"].get("expanded") != r["count"]["new"].get("expanded")]
print("other number of expanded labels:", len(labels))
for key, name in GROUPS.items():
    group = [r for r in rows if r["group"] == key and not any(run.get("failed") for run in runs(r))]
    if not group:
        continue
    print(f"\n## {name}, {len(group)} crafts")
    seconds = lambda r, version: statistics.median(run["seconds"] for run in r["runs"][version])
    for version in ["new", "again"]:
        pairs = [(seconds(r, "base"), seconds(r, version)) for r in group]
        print(f"time {version}: {sum(a for a, _ in pairs):.2f} -> {sum(b for _, b in pairs):.2f} s, total {interval(pairs, total)}, mean ratio {interval(pairs, mean)}")
    long = [(seconds(r, "base"), seconds(r, "new")) for r in group if seconds(r, "base") > 0.1]
    if len(long) > 4:
        print(f"time new, {len(long)} crafts over 0.1 s: mean ratio {interval(long, mean)}")
    pairs = [(r["count"]["base"]["instructions"], r["count"]["new"]["instructions"]) for r in group]
    print(f"instructions: {sum(a for a, _ in pairs) / 1e9:.1f} -> {sum(b for _, b in pairs) / 1e9:.1f} G, total {interval(pairs, total)}, mean ratio {interval(pairs, mean)}")
    parts = {version: sum((collections.Counter(r["count"][version]["parts"]) for r in group), collections.Counter()) for version in ["base", "new"]}
    print("  parts:", ", ".join(f"{p} {parts['base'][p] / 1e9:.2f} -> {parts['new'][p] / 1e9:.2f} G" for p in parts["base"]))
    for what in ["expanded", "cells"]:
        a, b = (sum(r["count"][version][what] for r in group) for version in ["base", "new"])
        print(f"  {what}: {a:,} -> {b:,} ({100 * (b / max(a, 1) - 1):+.2f}%)")
    peaks = [(statistics.median(x["peak"] for x in r["runs"]["base"]), statistics.median(x["peak"] for x in r["runs"]["new"])) for r in group]
    print(f"  peak: largest {max(a for a, _ in peaks) / 2**20:.0f} -> {max(b for _, b in peaks) / 2**20:.0f} MiB, largest increase {max(b - a for a, b in peaks) / 2**20:.1f} MiB, largest decrease {max(a - b for a, b in peaks) / 2**20:.1f} MiB")
