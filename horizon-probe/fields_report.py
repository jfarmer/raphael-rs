"""fields_report.py <fields-*.jsonl>...: labels in Horizon with each field alone and left out."""
import json, sys

rows = [json.loads(x) for p in sys.argv[1:] for x in open(p)]
fields = ["durability", "Inner Quiet", "Manipulation", "Great Strides", "unused actions", "Steady Hand", "Waste Not", "Innovation", "cap"]
names = {0: "none", 511: "all"} | {1 << i: "only " + f for i, f in enumerate(fields)} | {511 ^ 1 << i: "without " + f for i, f in enumerate(fields)}
groups = ["full", "specialist", "below", "charges", "adversarial", "heavy"]
print(len(rows), "crafts")
print(f"{'':24}" + "".join(f"{g:>20}" for g in groups))
for v, name in names.items():
    line = f"{name:24}"
    for g in groups:
        rs = [r["runs"] for r in rows if r["group"] == g]
        # The craft that crosses `LARGE_LENGTH` hides the others.
        rs = [r for r in rs if max(x["counts"]["horizon_expanded"] for x in r.values()) < 2 * max(r["0"]["counts"]["horizon_expanded"], 1000)]
        a = sum(r["0"]["counts"]["horizon_expanded"] for r in rs)
        b = sum(r[str(v)]["counts"]["horizon_expanded"] for r in rs)
        line += f"{b / 1e6:11.2f} {100 * b / a - 100:+7.1f}%"
    t = sum(r["runs"][str(v)]["counts"]["t_remove"] for r in rows) / 1e9
    print(line + f"  removal {t:6.1f} s")
print("wrong answers:", [(r["craft"], v) for r in rows for v in r["runs"] if r["runs"][v]["answer"] != r["runs"]["0"]["answer"]])
h = [r["runs"]["0"] for r in rows if r["group"] == "heavy"]
print("heavy: generated", sum(x["generated"] for x in h) / 1e6, "expanded", sum(x["expanded"] for x in h) / 1e6)
