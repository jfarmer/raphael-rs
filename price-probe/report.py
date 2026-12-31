"""report.py <folder with counts-*.jsonl>: the tables of gate 1."""
import ast, collections, glob, json, math, statistics as st, sys

rows = [json.loads(x) for f in glob.glob(sys.argv[1] + "/**/counts-*.jsonl", recursive=True) for x in open(f)]
GROUPS = ["full", "specialist", "below", "charges", "adversarial", "three tables"]
KINDS = ["last", "best", "converged", "ceiling"]
by = {g: [r for r in rows if r["group"] == g] for g in GROUPS}


def tables(run): return sum(x.startswith("table") for x in run["notes"])
def price_list(text): return ast.literal_eval(text)
def note(run, word): return next((x for x in run["notes"] if x.startswith(word)), None)
def kind(r, k):
    """The run with the prices `k`, or the base if they change nothing."""
    x = r["runs"].get(k)
    return r["runs"]["proposed"] if x is None or x["same_price"] else x
def score(run): return run["answer"]
def geo(v): return 100 * (math.exp(st.fmean(map(math.log, v))) - 1) if v else float("nan")


print("crafts", len(rows), "answers", collections.Counter(r["runs"]["proposed"]["answer"][:12] for r in rows if not r["runs"]["proposed"]["answer"][0].isdigit()))
bad = [(r["craft"], k, r["runs"][k]["answer"], r["runs"]["proposed"]["answer"]) for r in rows for k in r["runs"] if score(r["runs"][k]) != score(r["runs"]["proposed"])]
print("other quality, steps or duration:", bad)
print("other actions:", collections.Counter((r["group"], k) for r in rows for k in r["runs"] if r["runs"][k]["actions"] != r["runs"]["proposed"]["actions"]))
print("runs with Valgrind that differ or failed:", [(r["craft"], k) for r in rows for k, x in r["runs"].items() if x.get("repeats") is False or "instructions" in x and x["instructions"] is None])

print("\ngroup | crafts | tables of the base | second table | check Unknown, Excluded | how build ended | later tables")
for g, v in by.items():
    checks = collections.Counter(note(r["runs"]["proposed"], "check").split()[1].split("(")[0] for r in v if note(r["runs"]["proposed"], "check"))
    ends = collections.Counter((note(r["runs"]["proposed"], "end") or "end none").split()[1] for r in v)
    n = collections.Counter(tables(r["runs"]["proposed"]) for r in v)
    print(g, "|", len(v), "|", dict(sorted(n.items())), "|", sum(c for t, c in n.items() if t > 1), "|", dict(checks), "|", dict(ends), "|", sum(r["runs"]["proposed"].get("later", 0) for r in v))

print("\ngroup, prices | affected crafts | tables build | later | cells | generated | expanded | instructions: sum, mean of all, mean of affected, worst, best")
for g, v in by.items():
    for k in KINDS:
        hit = [r for r in v if k in r["runs"] and not r["runs"][k]["same_price"]]
        base = [r["runs"]["proposed"] for r in v]
        new = [kind(r, k) for r in v]
        change = lambda f: (lambda a, b: f"{a/1e6:.1f} -> {b/1e6:.1f} M ({100*(b/a-1):+.1f}%)" if a else "0")(sum(map(f, base)), sum(map(f, new)))
        out = [f"{g}, {k}", len(hit), f"{sum(map(tables, base))} -> {sum(map(tables, new))}", f"{sum(x['later'] for x in base)} -> {sum(x['later'] for x in new)}"]
        out += [change(lambda x, f=f: x[f]) for f in ("cells", "generated", "expanded")]
        if k != "converged" and all(x.get("instructions") for x in base + new):
            pairs = [(kind(r, k)["instructions"] / r["runs"]["proposed"]["instructions"], r["craft"]) for r in v]
            on = [kind(r, k)["instructions"] / r["runs"]["proposed"]["instructions"] for r in hit]
            a, b = (sum(x["instructions"] for x in y) / 1e9 for y in (base, new))
            out += [f"{a:.1f} -> {b:.1f} G ({100*(b/a-1):+.1f}%), {geo([p for p, _ in pairs]):+.1f}%, {geo(on):+.1f}%, {100*(max(pairs)[0]-1):+.0f}%, {100*(min(pairs)[0]-1):+.0f}%"]
        print(" | ".join(map(str, out)))

print("\nprices: ratio to the final price (the table with the lowest bound), median [quartiles], crafts with a check that ends with Unknown and a second table")
for g, v in by.items():
    ratios = collections.defaultdict(list); rounds = []; near = collections.Counter(); n = 0
    for r in v:
        base = r["runs"]["proposed"]; check, end = note(base, "check"), note(base, "end")
        if not check or "Unknown" not in check or not end: continue
        n += 1
        final = min(ast.literal_eval(end[end.index("["):]), key=lambda x: x[1])[0]
        shown = [ast.literal_eval("[" + x + "]") for x in check[check.index("[") + 1:-1].split("] [")]
        conv = note(base, "converged"); conv = ast.literal_eval(conv[conv.index("["):])
        rounds.append(int(check.split()[2]))
        for name, p in zip(("last", "best", "proposed", "converged"), shown + [conv]):
            for i, what in enumerate(("cp", "durability", "tick", "heart")):
                if final[i]: ratios[name, what].append(p[i] / final[i])
            near[name] += all(abs(p[i] - final[i]) <= .25 * final[i] for i in (0, 1))
    if not n: continue
    print(f"== {g}: {n} crafts, rounds of the check {st.median(rounds)} (most {max(rounds)}); CP and durability price both within 25% of the final ones: {dict(near)}")
    for (name, what), x in ratios.items():
        q = st.quantiles(x, n=4) if len(x) > 1 else [x[0]] * 3
        print(f"   {name} {what}: {q[1]:.2f} [{q[0]:.2f}, {q[2]:.2f}] of {len(x)}")

print("\nbounds at the first length that survives, for a second table with `last` | second table no better than the free first one | final CP price is 0 | median of the bound over the target: first table, last, final")
for g, v in by.items():
    worse = zero = n = 0; ratios = []
    for r in v:
        x = r["runs"].get("last"); end = x and note(x, "end")
        if not end or x["same_price"] or tables(x) < 2: continue
        n += 1; target = int(end.split()[3]); uppers = [u for _, u in ast.literal_eval(end[end.index("["):])]
        final = min(ast.literal_eval(end[end.index("["):]), key=lambda x: x[1])
        worse += uppers[1] >= uppers[0]; zero += final[0][0] == 0
        ratios.append((uppers[0] / target, uppers[1] / target, final[1] / target))
    if n: print(f"{g} | {n} | {worse} | {zero} | {[round(st.median(x), 2) for x in zip(*ratios)]}")

print("\ninstructions with 95% intervals that resample crafts: sum | mean of all | mean of the affected crafts | faster by over 2%, slower by over 2% | sum without the craft that changes most")
rng = __import__("random").Random(5)
for g, v in by.items():
    for k in ("last", "best", "ceiling"):
        p = [(r["runs"]["proposed"]["instructions"], kind(r, k)["instructions"], k in r["runs"] and not r["runs"][k]["same_price"]) for r in v]
        total = lambda s: 100 * (sum(b for _, b, _ in s) / sum(a for a, _, _ in s) - 1)
        mean = lambda s: geo([b / a for a, b, _ in s])
        def span(f, s):
            x = sorted(f(rng.choices(s, k=len(s))) for _ in range(4000)); return f"{f(s):+.1f}% [{x[100]:+.1f}, {x[-101]:+.1f}]"
        hit = [x for x in p if x[2]]; most = max(p, key=lambda x: abs(x[1] - x[0]))
        print(f"{g}, {k} | {sum(a for a, _, _ in p)/1e9:.1f} -> {sum(b for _, b, _ in p)/1e9:.1f} G, {span(total, p)} | {span(mean, p)} | {len(hit)}: {span(mean, hit)} | {sum(b < .98 * a for a, b, _ in p)}, {sum(b > 1.02 * a for a, b, _ in p)} | {total([x for x in p if x is not most]):+.1f}%")
