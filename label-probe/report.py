"""report.py <results-*.jsonl>: phases, counts and other ways to prune, by group."""
import json, random, statistics as st, sys

rows = [json.loads(l) for p in sys.argv[1:] for l in open(p)]
WALL = "expand accept record prune_pending cut_new prune_new compare merge split free history".split()
CPU = "cpu_collect cpu_sort cpu_cover cpu_shrink cpu_back cpu_last_waiting cpu_new_shorter cpu_new_same cpu_new_waiting cpu_waiting_new".split()
KEYS = ["answer", "actions", "generated", "expanded", "cells"]
rng = random.Random(1)
bad = 0
for r in rows:
    every = [x for v in r["runs"].values() for x in v]
    if any(x.get("failed") or any(x.get(k) != every[0].get(k) for k in KEYS) for x in every):
        bad += 1
        print("DIFFERENT", r["group"], r["craft"], [x["answer"] for x in every])
print(len(rows), "crafts,", bad, "with a failure or different work")


def part(run, name, sizes=("small", "large")):
    return sum(run.get(s, {}).get(name, 0) for s in sizes)


for g in dict.fromkeys(r["group"] for r in rows):
    v = [r for r in rows if r["group"] == g]
    seconds = lambda mode: sum(st.mean(x["seconds"] for x in r["runs"][mode]) for r in v)
    print(f"\n== {g}: {len(v)} crafts, base {seconds('base'):.2f} s, with timers {seconds('time'):.2f} s")
    w = [r for r in v if "one" in r["runs"]]
    if not w:
        continue
    for mode, whole in [("time", seconds("time")), ("one", sum(r["runs"]["one"][0]["seconds"] for r in w))]:
        value = lambda name, *a: sum(st.mean(part(x, name, *a) for x in r["runs"][mode]) for r in w) / 1e9
        show = lambda names: ", ".join(f"{n} {value(n):.3f} ({100*value(n)/whole:.1f}%)" for n in names)
        print(f" {mode}: {whole:.2f} s, contour {value('contour'):.2f}, take_best {value('take_best'):.2f}")
        print("   wall:", show(WALL), f"; rest of contour {value('contour')-sum(map(value, WALL)):.3f}")
        print("   small depths only:", ", ".join(f"{n} {value(n, ['small']):.3f}" for n in ["expand", "accept", "prune_new", "compare"]))
        print("   cpu:", show(CPU))
    c = lambda name: sum(part(r["runs"]["count"][0], name) for r in w)
    n = c("new")
    if not n:
        continue
    print(f" counts, M: generated {c('generated')/1e6:.2f}, finished {c('finished')/1e6:.2f}, new {n/1e6:.2f}, after prune {c('pruned')/1e6:.2f}, after shorter {c('after_shorter')/1e6:.2f}, after same {c('after_same')/1e6:.2f}, after waiting {c('after_waiting')/1e6:.2f}; takes {c('takes')}")
    print(f"   of the new: covered on arrival {100*c('arrived_covered')/n:.2f}%, removed later {100*c('removed_later')/n:.2f}% (CP order {c('removed_later_cp_order')}); in a batch {100*c('removable_in_batch')/c('generated'):.2f}% of the generated")
    print(f"   runs {c('runs')/1e6:.2f} M, {n/c('runs'):.2f} labels each, runs of one {100*c('runs_of_one')/c('runs'):.1f}% with {100*c('runs_of_one')/n:.1f}% of the labels; labels for each effects {n/c('classes'):.0f}")
    print(f"   blocks compared for each label: {c('blocks_kept_scan')/n:.3f} + {c('blocks_later_scan')/n:.3f}, CP order {c('blocks_cp_order')/n:.3f}")
    t = lambda name: sum(part(r["runs"]["variants"][0], "v_" + name) for r in w)
    old = t("old_sort") + t("old_cover")
    one = sum(r["runs"]["one"][0]["seconds"] for r in w)
    print(f" ways to prune, 1 thread, ns for each label ({t('labels')/1e6:.1f} M):")
    for name, parts in dict(now=["old_sort", "old_cover"], std=["std_sort", "old_cover"], cp=["cp_sort", "cp_cover"], packed=["packed_sort", "packed_cover"], classes=["class_sort", "class_cover"]).items():
        all_ = sum(map(t, parts))
        print(f"   {name}: {' + '.join(format(t(p) / t('labels'), '.1f') for p in parts)}; {100*(all_/old-1):+.1f}% of the step, {(all_-old)/1e9:+.2f} s = {100*(all_-old)/1e9/one:+.2f}% of the solve with 1 thread")
