"""details.py <folder>: the failed allocations, the state of the renderers that did not reply, and the memory of single crafts."""
import collections, glob, json, re, statistics as st, sys

runs = [x for path in glob.glob(sys.argv[1] + "/**/chrome-*.jsonl", recursive=True) for x in map(json.loads, open(path))]
allocations, states, first = [], collections.Counter(), collections.Counter()
for x in runs:
    bad = x["pages"][-1]["end"] != "finished" or any("OutOf" in s["answer"] for p in x["pages"] for s in p["solved"])
    for a in x["failed_allocations"]:
        size, pages, grows, by_one = re.search(r"\) (\d+) (\d+) (\w+) (\w+)", a).groups()
        allocations.append((int(size) / 2**20, int(pages) / 2**14, grows, by_one, bad))
    if x["pages"][-1]["end"].startswith("no reply"):
        t = x["threads"] or []
        crash = "crash in the kernel log" if any("trap" in k or "segfault" in k for k in x["kernel"]) else "V8 out of memory" if "OOM" in "\n".join(x["log"]) else "no crash logged"
        states[crash, "a thread uses CPU" if any(q[2] > 0 for q in t) else "no thread uses CPU", tuple(sorted({q[1] for q in t}))] += 1
        first["renderer pid still there"] += 1
print("failed allocations", len(allocations), "WebAssembly refuses to grow", collections.Counter((a[2], a[3]) for a in allocations), "in runs that still finish", sum(not a[4] for a in allocations))
print("  size MiB: least, median, most", *(round(f(a[0] for a in allocations), 2) for f in (min, st.median, max)), "| memory GiB then", *(round(f(a[1] for a in allocations), 2) for f in (min, st.median, max)))
print("renderers without a reply", dict(states))
data = [p["most"]["data"] for x in runs for p in x["pages"][-1:] if p.get("most") and p["solved"] and "OutOf" in p["solved"][-1]["answer"]]
print("data MiB with OutOfMemory", min(data, default=None), max(data, default=None))
for name in ("fresh", "website"):
    c = collections.defaultdict(list)
    for x in runs:
        if x["name"] == name:
            for s in x["pages"][0]["solved"]:
                c[s["craft"]].append((s["bytes"] / 2**30, s["seconds"], s["answer"][:14]))
    for craft, v in sorted(c.items(), key=lambda t: -max(b for b, _, _ in t[1]))[:9]:
        print(name, craft, len(v), "GiB", round(min(b for b, _, _ in v), 2), round(max(b for b, _, _ in v), 2), "s", round(st.median(s for _, s, _ in v), 1), collections.Counter(a for _, _, a in v))
