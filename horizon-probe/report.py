"""report.py <profile-*.jsonl>...: tables for each group of crafts."""
import json, random, sys
from statistics import median

rows = [json.loads(x) for path in sys.argv[1:] for x in open(path)]
order = ["full", "specialist", "below", "charges", "adversarial", "heavy"]
print(len(rows), "crafts")
G = 1e9


def interval(pairs):
    """95% interval of sum(a) / sum(b), resampling the crafts."""
    rng = random.Random(1)
    values = []
    for _ in range(2000):
        s = [pairs[rng.randrange(len(pairs))] for _ in pairs]
        values.append(sum(a for a, _ in s) / max(sum(b for _, b in s), 1e-9))
    values.sort()
    return f"[{100 * values[50]:.1f}, {100 * values[1949]:.1f}]"


for name in order:
    group = [r for r in rows if r["group"] == name and "total" in r["runs"]["callgrind"]]
    failed = [r["craft"] for r in rows if r["group"] == name and "total" not in r["runs"]["callgrind"]]
    calls = [r["runs"]["callgrind"] for r in group]
    counts = [r["runs"]["0"]["counts"] for r in group]
    four = [r["runs"]["four"]["counts"] for r in group]
    total = sum(c["total"] for c in calls)
    print(f"\n== {name}: {len(group)} crafts, failed {failed}, {total / G:.1f} G instructions, four threads {sum(r['runs']['four']['seconds'] for r in group):.2f} s")
    part = lambda p: sum(c["parts"][p] for c in calls)
    print("share of all instructions, %:", {p: round(100 * part(p) / total, 1) for p in calls[0]["parts"]})
    print("G instructions:", {p: round(part(p) / G, 1) for p in calls[0]["parts"]})
    s = lambda k: sum(c[k] for c in counts)
    labels = s("horizon_expanded")
    print(f"labels {labels / 1e6:.2f} M in Horizon of {sum(r['runs']['0']['expanded'] for r in group) / 1e6:.2f} M; at a length with a solution {s('counts_unused_solved') / 1e6:.2f}, strict {s('counts_unused_strict') / 1e6:.2f}, counts read {s('counts_used') / 1e6:.2f}")
    print(f"runs {s('runs') / 1e6:.2f} M, short {s('short_runs') / 1e6:.2f} M with {s('short_run_labels') / 1e6:.2f} M labels; effects by layer {s('layer_effects') / 1e6:.3f} M, by solve {s('solve_effects') / 1e6:.3f} M; chunks {s('chunks') / 1e6:.3f} M")
    unread = []
    for c, n in zip(calls, counts):
        never = n["counts_unused_solved"] + n["counts_unused_strict"]
        unread.append((c["parts"]["count"] * never / max(n["horizon_expanded"], 1), c["total"]))
    print(f"H6: unread counts {sum(a for a, _ in unread) / G:.1f} G = {100 * sum(a for a, _ in unread) / total:.2f}% {interval(unread)}")
    print(f"H7: Poor lookup in normal mode {sum(c['parts']['poor'] for c, r in zip(calls, group) if r['craft'].split(',')[9] == '0') / G:.2f} G = {100 * sum(c['parts']['poor'] for c, r in zip(calls, group) if r['craft'].split(',')[9] == '0') / total:.2f}%")
    for what in ["layer_effects", "solve_effects"]:
        save = [(c["parts"]["setup"] * (1 - n[what] / max(n["runs"], 1)), c["total"]) for c, n in zip(calls, counts)]
        print(f"H7: setup repeated, cache by {what}: {sum(a for a, _ in save) / G:.1f} G = {100 * sum(a for a, _ in save) / total:.2f}% {interval(save)}")
    phases = [k for k in four[0] if k.startswith("t_")]
    print("seconds, four threads:", {p: round(sum(c[p] for c in four) / G, 2) for p in phases})
    for v in "123":
        ok = [r for r in group if not r["runs"][v].get("failed")]
        base = [r["runs"]["0"]["counts"]["horizon_expanded"] for r in ok]
        new = [r["runs"][v]["counts"]["horizon_expanded"] for r in ok]
        ratios = sorted(b / a for a, b in zip(base, new) if a >= 1000)
        wrong = [r["craft"] for r in ok if r["runs"][v]["answer"] != r["runs"]["0"]["answer"]]
        other = sum(r["runs"][v]["actions"] != r["runs"]["0"]["actions"] for r in ok)
        search = sum(c["parts"]["part"] + c["parts"]["prune"] for c in calls)
        ideal = [((c["parts"]["part"] + c["parts"]["prune"]) * (1 - r["runs"][v]["counts"]["horizon_expanded"] / max(r["runs"]["0"]["counts"]["horizon_expanded"], 1)), c["total"]) for c, r in zip(calls, group) if not r["runs"][v].get("failed")]
        print(f"variant {v}: labels {sum(base) / 1e6:.2f} -> {sum(new) / 1e6:.2f} M ({100 * sum(new) / max(sum(base), 1) - 100:+.1f}%) {interval([(b - a, a) for a, b in zip(base, new)])}, median of {len(ratios)} crafts with 1000 labels {100 * median(ratios) - 100 if ratios else 0:+.1f}%, at most {100 * max(ratios, default=1) - 100:+.1f}%; best possible saving {100 * sum(a for a, _ in ideal) / total:.1f}% {interval(ideal)}; wrong answers {wrong}; other actions {other}")
        new_all, base_all = (sum(r["runs"][x]["expanded"] for r in ok) for x in (v, "0"))
        print(f"    all labels {base_all / 1e6:.2f} -> {new_all / 1e6:.2f} M; first pass removed {sum(r['runs'][v]['counts']['removed'] for r in ok) / 1e6:.2f} of {sum(r['runs'][v]['counts']['before_removal'] for r in ok) / 1e6:.2f} M; seconds of the removal {sum(r['runs'][v]['counts']['t_remove'] for r in ok) / G:.1f}")
