"""each_report.py <results>...: the median change of CPU time from `0-base`, and from its aligned build, in Markdown."""
import collections, json, statistics, sys

rows = collections.defaultdict(dict)
cpus = {}
for path in sys.argv[1:]:
    for line in open(path):
        x = json.loads(line)
        rows[path, x["craft"], x["round"]][x["program"]] = x
        cpus[path] = x["cpu"]
programs = sorted({p for r in rows.values() for p in r})
crafts = sorted({k[1] for k in rows})
work = collections.defaultdict(set)
for (_, craft, _), r in rows.items():
    work[craft] |= {(x.get("answer"), tuple(x.get("work", []))) for x in r.values()}
print("Crafts with different answers or work counts:", [c for c in crafts if len(work[c]) != 1])


def change(metric, program, keep):
    base = "0-base-aligned" if program.endswith("-aligned") else "0-base"
    v = [r[program][metric] / r[base][metric] - 1 for k, r in rows.items() if keep(k) and program in r and base in r and metric in r[program] and metric in r[base]]
    return f"{100 * statistics.median(v):+.1f}%" if v else ""


for metric in ("cpu_seconds", "seconds"):
    print(f"\n### {metric}\n\n| Program | all | " + " | ".join(f"`{c}`" for c in crafts) + " |\n|---|---|" + "---|" * len(crafts))
    for p in programs:
        print(f"| {p} | {change(metric, p, lambda k: True)} | " + " | ".join(change(metric, p, lambda k: k[1] == c) for c in crafts) + " |")
print("\n### cpu_seconds by processor\n\n| Program | " + " | ".join(sorted(set(cpus.values()))) + " |\n|---|" + "---|" * len(set(cpus.values())))
for p in programs:
    print(f"| {p} | " + " | ".join(change("cpu_seconds", p, lambda k: cpus[k[0]] == c) for c in sorted(set(cpus.values()))) + " |")
