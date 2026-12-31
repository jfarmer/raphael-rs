"""report.py <counts-*.jsonl ...>: where the fill goes, and what could be left out."""
import collections, json, random, re, statistics, sys

GROUPS = {"full": "1. Full quality", "specialist": "2. Specialist", "below": "3. Below full quality", "charges": "4. Charges", "adversarial": "5. Adversarial", "three tables": "6. Three or more tables", "slowest tenth": "7. Slowest tenth of the normal crafts"}
rows = [json.loads(line) for path in sys.argv[1:] for line in open(path)]
FILLS = ["first", "second", "third", "later", "search_first", "search_later"]
MOVES = ["unbeaten", "class_moves", "distinct_moves"]
SAMPLED = ["needed", "by_child", "by_child_same_second"]


def interval(pairs):
    """95% interval of sum(new) / sum(old) - 1 when the crafts are drawn again."""
    rng = random.Random(1)
    ratios = sorted((lambda s: sum(b for _, b in s) / sum(a for a, _ in s) - 1)(rng.choices(pairs, k=len(pairs))) for _ in range(2000))
    return f"[{100 * ratios[50]:+.1f}, {100 * ratios[1949]:+.1f}]"


def tables(log):
    found = collections.OrderedDict()
    for event in log:
        kind, _, rest = event.partition(" ")
        x = rest.split()
        if kind == "new":
            found[x[0]] = dict(id=int(x[0]), maker=x[1], updates=0, seconds=0, moves={})
        elif kind == "extend":
            found[x[0]]["updates"] += int(x[4])
            found[x[0]]["seconds"] += float(x[5])
        elif kind == "moves":
            found[x[0]]["moves"] = {k: int(v) for k, v in re.findall(r"(\w+): (\d+)[,\s]", rest)}
            found[x[0]]["claims"] = {int(a): (int(b), int(c)) for a, b, c in re.findall(r"(\d+): \[(\d+), (\d+)\]", rest)}
        elif kind == "children":
            a, b, lists = rest.split(" ", 2)
            for table, (reads, excluded, alone) in zip(found.values(), json.loads(lists)):
                table.update(reads=reads, excluded=excluded, alone=alone, children=int(a))
    return found


bad = [r["craft"] for r in rows for run in r["runs"].values() if run.get("failed")]
print("crafts", len(rows), "failed runs", bad)
differ = [(r["craft"], k, run["answer"]) for r in rows for k, run in r["runs"].items() if run["answer"] != r["runs"]["base"]["answer"]]
print("other quality, steps or duration:", [x for x in differ if "nterrupted" not in x[2]], "stopped at the limit:", len([x for x in differ if "nterrupted" in x[2]]))
claims = collections.defaultdict(lambda: [0, 0])
for key, name in GROUPS.items():
    group = [r for r in rows if r["group"] == key]
    if not group:
        continue
    total = sum(r["runs"]["base"]["instructions"]["total"] for r in group)
    print(f"\n## {name}, {len(group)} crafts, {total / 1e9:.1f} G")
    part = lambda phase: sum(r["runs"]["base"]["instructions"][phase] for r in group)
    show = lambda x: f"{x / 1e9:.2f} G {100 * x / total:.1f}%"
    fill = sum(part(p) for p in FILLS)
    fills = [sum(r["runs"]["base"]["instructions"][p] for p in FILLS) / r["runs"]["base"]["instructions"]["total"] for r in group]
    print("fill", show(fill), f"median craft {100 * statistics.median(fills):.1f}%;", ", ".join(f"{p} {show(part(p))}" for p in FILLS))
    print("others:", ", ".join(f"{p} {show(part(p))}" for p in ["graph", "new_table", "propose", "classes", "length", "expand", "count", "prune", "plan", "contour_fill", "contour"]))
    sums = {"first": collections.Counter(), "others": collections.Counter()}
    alone = collections.Counter()
    for r in group:
        found = tables(r["runs"]["count"]["log"])
        work = sum(t["updates"] for t in found.values())
        filled = sum(r["runs"]["base"]["instructions"][p] for p in FILLS)
        for t in found.values():
            kind = "first" if t["id"] == 0 else "others"
            c, m = sums[kind], t["moves"]
            if m:
                w = filled * t["updates"] / work
                c["all"] += w
                for x in MOVES:
                    c[x] += w * m[x] / m["moves"]
                for x in SAMPLED:
                    c[x] += w * m[x] / m["sampled"]
                c["layer_needed"] += w * m["layer_needed"] / max(m["layer_sampled"], 1)
                for set_, (a, b) in t["claims"].items():
                    claims[set_][0] += a
                    claims[set_][1] += b
            if t.get("children") and len(found) > 1:
                alone["tables"] += 1
                alone["excludes nothing"] += t["excluded"] == 0
                alone["excludes nothing alone"] += t["alone"] == 0
                alone["alone under 0.1%"] += t["alone"] < t["children"] / 1000
                alone[f"nothing alone, table {min(t['id'], 3)}"] += t["alone"] == 0
    for kind, c in sums.items():
        if c["all"]:
            print(f"{kind}: {show(c['all'])}; left:", ", ".join(f"{x} {100 * c[x] / c['all']:.0f}%" for x in MOVES + SAMPLED + ["layer_needed"]))
    both = sums["first"] + sums["others"]
    for x in SAMPLED[:1] + SAMPLED[1:] + MOVES[:1]:
        print(f"  saving at most if only `{x}` moves stay: {show(both['all'] - both[x])}")
    print("tables and children:", dict(alone))
    built = collections.Counter(sum(x.startswith("new") and " build " in x for x in r["runs"]["base"]["log"]) for r in group)
    print("tables of build:", sorted(built.items()))
    for most in ["1", "2", "3", "5", "best"]:
        pairs, changed, slow, faster = [], 0, 0, 0
        for r in group:
            base = r["runs"]["base"]["instructions"]["total"]
            runs = {k[5:]: v for k, v in r["runs"].items() if k.startswith("most")}
            if most == "best":
                new = min([base] + [v["instructions"]["total"] for v in runs.values() if v.get("instructions")])
            elif most in runs:
                changed += 1
                if not runs[most].get("instructions"):
                    slow += 1
                    continue
                new = runs[most]["instructions"]["total"]
            else:
                new = base
            faster += new < 0.98 * base
            pairs.append((base, new))
        a, b = (sum(p[i] for p in pairs) for i in (0, 1))
        ratio = statistics.geometric_mean([y / x for x, y in pairs])
        print(f"  most {most}: {a / 1e9:.1f} -> {b / 1e9:.1f} G, {100 * (b / a - 1):+.1f}% {interval(pairs)}, mean ratio {100 * (ratio - 1):+.1f}%, changed {changed}, faster by over 2% {faster}, too slow to count {slow}")
print("\nclaims by the parts that grow (1 IQ, 2 WN, 4 Inno, 8 Ven, 16 GS, 32 SSH, 64 HS, 128 Exp): pairs, refuted")
for set_, (a, b) in sorted(claims.items(), key=lambda x: -x[1][0])[:30]:
    print("  ", set_, a, b, f"{100 * b / a:.1f}%")
