"""report.py <folder>: how often each kind of run fails, where, and what the renderer process looked like."""
import collections, glob, json, math, sys


def interval(k, n):
    """The exact 95% interval of a rate (Clopper-Pearson)."""
    def tail(p, ks):
        return sum(math.comb(n, i) * p**i * (1 - p) ** (n - i) for i in ks)
    def solve(f):
        lo, hi = 0.0, 1.0
        for _ in range(60):
            mid = (lo + hi) / 2
            lo, hi = (mid, hi) if f(mid) else (lo, mid)
        return lo
    low = 0 if k == 0 else solve(lambda p: tail(p, range(k, n + 1)) < 0.025)
    high = 1 if k == n else solve(lambda p: tail(p, range(0, k + 1)) > 0.025)
    return f"{100 * k / n:.1f}% [{100 * low:.1f}, {100 * high:.1f}]"


def kind(page):
    if page["end"] != "finished":
        return page["end"]
    answers = [x["answer"] for x in page["solved"]]
    if any("OutOfMemory" in x for x in answers):
        return "OutOfMemory"
    return "time limit" if any(x["interrupted"] for x in page["solved"]) else "ok"


runs = collections.defaultdict(list)
for path in glob.glob(sys.argv[1] + "/**/chrome-*.jsonl", recursive=True):
    for x in map(json.loads, open(path)):
        runs[x["name"]].append(x)
for name, xs in sorted(runs.items()):
    bad = [x for x in xs if any(kind(p) != "ok" for p in x["pages"])]
    print(f"{name}: {len(bad)} of {len(xs)} runs fail, {interval(len(bad), len(xs))};", dict(collections.Counter(kind(p) for x in xs for p in x["pages"])))
    peaks = [p["most"] for x in xs for p in x["pages"] if p.get("most")]
    print("   highest data MiB", max((p["data"] for p in peaks), default=None), "limit", {p["limit"] for p in peaks}, "least free MiB", min((p["free"] for p in peaks), default=None))
    for x in bad:
        i = next(i for i, p in enumerate(x["pages"]) if kind(p) != "ok")
        p = x["pages"][i]
        last = p.get("most") or (p["before"][-1] if p.get("before") else {})
        text = "\n".join(x.get("log", []))
        cause = "V8 out of memory" if "OOM" in text else ""
        print(f"   page {i + 1}, {kind(p)}: data {last.get('data')} of {last.get('limit')}, resident {last.get('resident')}, free {last.get('free')} MiB; {cause} kernel {len(x.get('kernel', []))} lines; failed allocations {len(x['failed_allocations'])}; {[(s['craft'][:12], s['answer'][:14], round(s['bytes'] / 2**30, 2)) for s in p['solved']]}")
