"""report.py <results-*.jsonl>: the shares of each phase and the possible saving, by group."""
import json, random, statistics as st, sys

PHASES = "cut_new prune_new compare c_back c_last c_new c_newwait merge rank select copy free history take_best".split()
COUNTS = "waiting eligible after_last kept new new_eligible new_pruned new_kept expanded expanded_waiting".split()
STEPS = ["back", "last", "new_vs_waiting", "merge", "rank", "select", "copy", "free"]
rows = [json.loads(l) for p in sys.argv[1:] for l in open(p)]


def analyse(run, counts):
    """Seconds of each phase, and of the part for labels that go back unchanged."""
    all_, saved, new = dict.fromkeys(STEPS, 0.0), dict.fromkeys(STEPS, 0.0), 0.0
    history = take = 0.0
    assert [t[:2] for t in run["takes"]] == [t[:2] for t in counts]
    for (_, _, ns, _), (_, _, _, cs) in zip(run["takes"], counts):
        t, c = dict(zip(PHASES, ns)), dict(zip(COUNTS, cs))
        unchanged = c["kept"] - c["expanded_waiting"]
        cpu = t["c_back"] + t["c_last"] + t["c_new"] + t["c_newwait"]
        wall = lambda part: t["compare"] * t[part] / cpu if cpu else 0
        time = dict(back=wall("c_back"), last=wall("c_last"), new_vs_waiting=wall("c_newwait"), **{k: t[k] for k in STEPS[3:]})
        both = c["kept"] + c["new_kept"]
        for k, x in time.items():
            of = c["waiting"] if k in STEPS[:3] else both
            all_[k] += x / 1e9
            saved[k] += x / 1e9 * (unchanged / of if of else 0)
        new += (t["cut_new"] + t["prune_new"] + wall("c_new")) / 1e9
        history += t["history"] / 1e9
        take += t["take_best"] / 1e9
    return dict(all=all_, saved=saved, new=new, history=history, take=take)


crafts, bad = [], []
for r in rows:
    runs = r["runs"]
    every = [x for v in runs.values() for x in v]
    base = runs["base"][0]
    keys = ["answer", "actions", "generated", "expanded", "cells"]
    if any(x.get("failed") for x in every) or any(x.get(k) != base.get(k) for x in every for k in keys):
        bad.append((r["group"], r["craft"], [(n, x["answer"], x.get("generated")) for n, v in runs.items() for x in v]))
        if any(x.get("failed") for x in every):
            continue
    counts = runs["count"][0]["takes"]
    c = {k: sum(t[3][i] for t in counts) for i, k in enumerate(COUNTS)}
    out = dict(group=r["group"], craft=r["craft"], passes=runs["count"][0]["passes"], counts=c, base=st.mean(x["seconds"] for x in runs["base"]), off=st.mean(x["seconds"] for x in runs["off"]))
    for name in ["time", "keep", "one"]:
        parts = [analyse(x, counts) for x in runs[name]]
        mean = lambda f: st.mean(map(f, parts))
        out[name] = dict(
            seconds=st.mean(x["seconds"] for x in runs[name]),
            contour=st.mean(x["contour_ns"] for x in runs[name]) / 1e9,
            all={k: mean(lambda p: p["all"][k]) for k in STEPS},
            saved={k: mean(lambda p: p["saved"][k]) for k in STEPS},
            new=mean(lambda p: p["new"]), history=mean(lambda p: p["history"]), take=mean(lambda p: p["take"]))
    # A row with waiting labels where the pass changed nothing, or only took labels from it.
    quiet = [t for t in counts if t[3][0]]
    out["rows"] = len(quiet)
    out["rows_no_new"] = sum(t[3][7] == 0 for t in quiet)
    crafts.append(out)

print(len(rows), "crafts,", len(bad), "with a failure or different work")
for b in bad:
    print("  BAD", *b)
rng = random.Random(1)
share = lambda v, part, name="time": 100 * sum(sum(x[name][part].values()) for x in v) / sum(x[name]["seconds"] for x in v)


def interval(v, f):
    s = sorted(f(rng.choices(v, k=len(v))) for _ in range(2000))
    return f"[{s[50]:.2f}, {s[1949]:.2f}]"


groups = list(dict.fromkeys(x["group"] for x in crafts))
print("\nPossible saving and upper limit, % of the solve")
for g in groups:
    v = [x for x in crafts if x["group"] == g]
    mean = lambda v, part="saved": st.mean(100 * sum(x["time"][part].values()) / x["time"]["seconds"] for x in v)
    print(f"{g}: {len(v)} crafts, {sum(x['time']['seconds'] for x in v):.2f} s (base {sum(x['base'] for x in v):.2f}, off {sum(x['off'] for x in v):.2f})")
    print(f"   passes: 0 {sum(x['passes']==0 for x in v)}, 1 {sum(x['passes']==1 for x in v)}, more {sum(x['passes']>1 for x in v)} (median {st.median([x['passes'] for x in v if x['passes']>1] or [0])}); Contour {sum(x['time']['contour'] for x in v):.2f} s")
    print(f"   saving, sum: {sum(sum(x['time']['saved'].values()) for x in v):.3f} s {share(v,'saved'):.2f}% {interval(v, lambda w: share(w,'saved'))}; mean of crafts {mean(v):.2f}% {interval(v, mean)}; largest {max(100*sum(x['time']['saved'].values())/x['time']['seconds'] for x in v):.2f}%")
    print(f"   all, sum: {sum(sum(x['time']['all'].values()) for x in v):.3f} s {share(v,'all'):.2f}%, mean {mean(v,'all'):.2f}%; work on new {sum(x['time']['new'] for x in v):.3f} s; history {sum(x['time']['history'] for x in v):.3f} s; take_best {sum(x['time']['take'] for x in v):.3f} s")
    print(f"   saving with kept memory {share(v,'saved','keep'):.2f}% of {sum(x['keep']['seconds'] for x in v):.2f} s, one thread {share(v,'saved','one'):.2f}% of {sum(x['one']['seconds'] for x in v):.2f} s; all: {share(v,'all','keep'):.2f}%, {share(v,'all','one'):.2f}%")
    for part in ["all", "saved"]:
        print(f"   {part}, ms:", ", ".join(f"{k} {1000*sum(x['time'][part][k] for x in v):.1f}" for k in STEPS))
    c = {k: sum(x["counts"][k] for x in v) for k in COUNTS}
    print("   labels, M:", ", ".join(f"{k} {n/1e6:.2f}" for k, n in c.items()))
    if c["waiting"]:
        u = c["kept"] - c["expanded_waiting"]
        print(f"   of the waiting: unchanged {100*u/c['waiting']:.1f}%, expanded {100*c['expanded_waiting']/c['waiting']:.1f}%, cut {100*(1-c['eligible']/c['waiting']):.1f}%, covered by last {100*(c['eligible']-c['after_last'])/c['waiting']:.1f}%, by new {100*(c['after_last']-c['kept'])/c['waiting']:.1f}%; per expanded {c['waiting']/c['expanded']:.2f}; rows without a kept new label {sum(x['rows_no_new'] for x in v)} of {sum(x['rows'] for x in v)}")
print("\nCrafts with the largest saving")
key = lambda x: sum(x["time"]["saved"].values())
for name, k in [("s", key), ("%", lambda x: 100 * key(x) / x["time"]["seconds"])]:
    for x in sorted(crafts, key=k, reverse=True)[:12]:
        print(f"  {k(x):.3f} {name}  {x['group']}  {x['craft']}  solve {x['time']['seconds']:.3f} s, saving {key(x):.3f} s, all {sum(x['time']['all'].values()):.3f} s, contour {x['time']['contour']:.3f} s, passes {x['passes']}, waiting {x['counts']['waiting']/1e6:.2f} M, expanded {x['counts']['expanded']/1e6:.2f} M")
for x in crafts:
    if x["craft"].startswith("776,65,12000,32300"):
        print("\nnamed", json.dumps(x, indent=None))
