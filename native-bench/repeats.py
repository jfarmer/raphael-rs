"""repeats.py <results>: compares `new`, and the copy `again` of `old`, with `old` on repeated crafts, in Markdown."""
import json, math, random, statistics, sys

rows = {}
for line in open(sys.argv[1]):
    x = json.loads(line)
    rows.setdefault(x["craft"], {})[x["version"]] = x
rows = {k: r for k, r in rows.items() if len(r) == 3 and all(x["end"] == "finished" for x in r.values())}
differ = [k for k, r in rows.items() if len({(a, tuple(w)) for x in r.values() for a, w in zip(x["answers"], x["work"])}) != 1]
print(f"{len(rows)} crafts finished with all three programs. Answers or work counts differ on {len(differ)}: {differ}\n")
rng = random.Random(0)
timers = sorted({name for r in rows.values() for name in r["old"]["timers"][0]})
print("| Mean change from old | new | 95% interval | copy of old | 95% interval |\n|---|---|---|---|---|")


def values(x, metric):
    return x[metric] if metric in x else [t.get(metric, 0) for t in x["timers"]]


for metric in ["seconds", "cpu_seconds", "all_bytes", *timers]:
    cells = []
    for version in ("new", "again"):
        logs = []
        for r in rows.values():
            pairs = [math.log(a / b) for a, b in zip(values(r[version], metric), values(r["old"], metric)) if a > 0 and b > 0]
            if pairs:
                logs.append(statistics.median(pairs))
        means = sorted(statistics.mean(rng.choices(logs, k=len(logs))) for _ in range(2000))
        cells += [f"{100 * statistics.mean(logs):+.2f}%", f"{100 * means[50]:+.2f}% to {100 * means[1949]:+.2f}%"]
    print(f"| {metric} | " + " | ".join(cells) + " |")
print("\n| Craft | metric | old | new | copy of old | new slower in |\n|---|---|---|---|---|---|")
for metric in ("seconds", "cpu_seconds"):
    change = lambda r: statistics.median(a - b for a, b in zip(r["new"][metric], r["old"][metric]))
    for k, r in sorted(rows.items(), key=lambda x: -abs(change(x[1])))[:10]:
        a, b, c = (statistics.median(r[v][metric]) for v in ("old", "new", "again"))
        slower = sum(x > y for x, y in zip(r["new"][metric], r["old"][metric]))
        print(f"| `{k}` | {metric} | {a:.3f} | {b:.3f} | {c:.3f} | {slower} of {len(r['new'][metric])} |")
if timers:
    print("\n| Craft | " + " | ".join(f"{t} old / new (ms)" for t in timers) + " |\n|---|" + "---|" * len(timers))
    median = lambda r, v, t: 1000 * statistics.median(values(r[v], t))
    for k, r in sorted(rows.items(), key=lambda x: -median(x[1], "old", "planning"))[:15]:
        print(f"| `{k}` | " + " | ".join(f"{median(r, 'old', t):.2f} / {median(r, 'new', t):.2f}" for t in timers) + " |")
