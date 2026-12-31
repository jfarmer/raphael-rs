"""forms_report.py <fields-*.jsonl>...: labels in Horizon with the cheaper forms of the comparison."""
import json, sys

rows = [json.loads(x) for p in sys.argv[1:] for x in open(p)]
names = {0: "none", 511: "all", 1023: "all, equal CP", 2047: "all, equal CP, quality", 4095: "all, equal CP, quality, slow", 319: "all without Waste Not, Inn.", 4096: "swap", 4607: "swap + all", 4097: "swap + durability", 8191: "swap + all, equal CP, q., s."}
groups = ["full", "specialist", "below", "charges", "adversarial", "heavy"]
print(len(rows), "crafts")
print(f"{'':29}" + "".join(f"{g:>20}" for g in groups))
for v, name in names.items():
    line = f"{name:29}"
    for g in groups:
        rs = [r["runs"] for r in rows if r["group"] == g]
        rs = [r for r in rs if max(x["counts"]["horizon_expanded"] for x in r.values()) < 2 * max(r["0"]["counts"]["horizon_expanded"], 1000)]
        a = sum(r["0"]["counts"]["horizon_expanded"] for r in rs)
        b = sum(r[str(v)]["counts"]["horizon_expanded"] for r in rs)
        line += f"{b / 1e6:11.2f} {100 * b / a - 100:+7.1f}%"
    heavy = [r["runs"][str(v)] for r in rows if r["group"] == "heavy"]
    c = lambda k: sum(x["counts"][k] for x in heavy) / 1e6
    print(line + f"  heavy: generated {sum(x['generated'] for x in heavy) / 1e6:.0f} M, pairs {c('pairs'):.0f} M for {c('before_removal'):.0f} M labels, swaps {c('swaps'):.0f} of {c('swaps') + c('not_swapped'):.0f} M")
print("wrong answers:", [(r["craft"], v) for r in rows for v in r["runs"] if r["runs"][v]["answer"] != r["runs"]["0"]["answer"]])
