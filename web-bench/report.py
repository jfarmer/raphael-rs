"""report.py <results-*.jsonl>...: the versions in Chrome, for the first and the second solve."""
import collections, json, math, random, sys

rows = [json.loads(x) for p in sys.argv[1:] for x in open(p)]
crafts = collections.defaultdict(dict)
for r in rows:
    crafts[r["craft"]][r["version"]] = r
print(len(rows), "pages,", len(crafts), "crafts, not finished:", [(r["craft"], r["version"], r["end"][:100]) for r in rows if r["end"] != "finished"])
score = lambda a: a.split(",[")[0]
print("other quality, steps or duration:", [c for c, v in crafts.items() if len({score(a) for r in v.values() for a in r["answers"]}) != 1])
print("other work in base again:", [c for c, v in crafts.items() if v["base"]["stats"] != v["base-again"]["stats"] and len({str(s) for k in ("base", "base-again") for s in v[k]["stats"]}) != 1])


def ci(pairs, f):
    rng = random.Random(1)
    v = sorted(f([pairs[rng.randrange(len(pairs))] for _ in pairs]) for _ in range(4000))
    return f"[{v[100]:+.1f}, {v[3899]:+.1f}]"


total = lambda s: 100 * sum(b for _, b in s) / sum(a for a, _ in s) - 100
ratio = lambda s: 100 * math.exp(sum(math.log(b / a) for a, b in s) / len(s)) - 100
for g, name in enumerate(["full", "specialist", "below", "charges", "adversarial", "heavy"]):
    rs = [v for v in crafts.values() if v["base"]["group"] == g and len(v) == 3 and all(r["end"] == "finished" for r in v.values())]
    acts = lambda r: set(r["answers"])
    print(f"\n{name}: {len(rs)} crafts, other actions {sum(acts(v['base']) != acts(v['new']) for v in rs)}")
    for i, solve in enumerate(["first solve", "second solve"]):
        mean = lambda v: (v["base"]["seconds"][i] + v["base-again"]["seconds"][i]) / 2
        t = [(mean(v), v["new"]["seconds"][i]) for v in rs]
        n = [(v["base"]["seconds"][i], v["base-again"]["seconds"][i]) for v in rs]
        print(f"  {solve}: {sum(a for a, _ in t):.2f} -> {sum(b for _, b in t):.2f} s, {total(t):+.1f}% {ci(t, total)}, mean ratio {ratio(t):+.1f}% {ci(t, ratio)}; base against itself {total(n):+.1f}% {ci(n, total)}, mean ratio {ratio(n):+.1f}% {ci(n, ratio)}")
    order = sorted((v["new"]["seconds"][0] - (v["base"]["seconds"][0] + v["base-again"]["seconds"][0]) / 2, c) for c, v in crafts.items() if v in rs)
    show = lambda c: (c, " ".join(f"{crafts[c][k]['seconds'][0]:.2f}" for k in ("base", "new", "base-again")))
    print("  first solve, most saved (base, new, base again):", [show(c) for _, c in order[:2]], "most added:", [show(c) for _, c in order[:-3:-1]])
    m = [(max(v["base"]["bytes"], v["base-again"]["bytes"]) / 2**20, v["new"]["bytes"] / 2**20) for v in rs]
    print(f"  WebAssembly memory: at most {max(a for a, _ in m):.0f} -> {max(b for _, b in m):.0f} MiB, change {min(b - a for a, b in m):+.0f} to {max(b - a for a, b in m):+.0f}")
