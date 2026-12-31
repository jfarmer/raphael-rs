"""report.py <counts-*.jsonl ...>: the tables of gate 1."""
import ast, collections, json, math, random, statistics, sys

GROUPS = {"full": "1. Full quality", "specialist": "2. Specialist", "below": "3. Below full quality", "charges": "4. Charges", "adversarial": "5. Adversarial", "three tables": "6. Three or more tables"}
BLOCK = 8
rows = [json.loads(line) for path in sys.argv[1:] for line in open(path)]
groups = {name: [r for r in rows if r["group"] == key] for key, name in GROUPS.items()}
groups = {k: v for k, v in groups.items() if v} or {"all": rows}


class Covers:
    def __init__(self, demand, from_root, to_end):
        self.demand, self.from_root, self.to_end = demand, from_root, to_end

    def width(self, left, length, kind):
        """The demands with `left` steps left in a table for `length` steps."""
        low = max(0, self.demand - self.from_root[length - left]) if kind == "range" else 0
        high = max(0, self.to_end[left])
        low = low // BLOCK * BLOCK
        return min((max(high, low) // BLOCK + 1) * BLOCK, self.demand + 1) - low


class Table:
    def __init__(self, maker, length, shape, layer):
        self.maker, self.made, self.shape, self.layer = maker, length, shape, layer
        self.fills, self.lengths, self.dropped = [], {length} if maker == "replace" else set(), None

    @property
    def cells(self):
        return sum(b - a for a, b in self.fills)

    @property
    def last(self):
        return max(self.lengths | {b // self.layer - 1 for _, b in self.fills})

    def needed(self, covers, kind, length=None):
        """The cells of all fills that a table for `length` needs."""
        length = length or self.last
        c = covers[self.shape]
        return sum(self.layer / (c.demand + 1) * c.width(left, max(length, left), kind)
                   for a, b in self.fills for left in range(a // self.layer, b // self.layer))


def replay(log):
    covers, tables, alive, facts = {}, {}, {}, collections.Counter()
    peak = most = 0
    for event in log:
        kind, _, rest = event.partition(" ")
        x = rest.split()
        if kind == "covers":
            name, demand, lists = rest.split(" ", 2)
            a, b = lists.split("] [")
            covers[name] = Covers(int(demand), ast.literal_eval(a + "]"), ast.literal_eval("[" + b))
        elif kind == "new":
            tables[x[0]] = alive[x[0]] = Table(x[1], int(x[2]), x[3], int(x[4]))
        elif kind == "extend":
            tables[x[0]].fills.append((int(x[2]), int(x[3])))
        elif kind == "drop":
            facts["drop " + x[0]] += 1
            alive.pop(x[1]).dropped = x[0]
        elif kind == "shorten":
            facts["shorten"] += 1
        elif kind == "bytes":
            peak = max(peak, int(x[0]))
            most = max(most, len(alive))
        elif kind == "search":
            facts["searches"] += 1
            for t in alive.values():
                t.lengths.add(int(x[0]))
        elif kind == "built":
            facts["built " + x[0]] += 1
        elif kind == "chosen":
            facts["chosen " + x[0]] += 1
    return covers, list(tables.values()), facts, peak, most


def check_reads(log):
    """The searches in which a layer was read, and the reads below the range."""
    covers, _, _, _, _ = replay(log)
    length, layers, below = None, 0, []
    for event in log:
        kind, _, rest = event.partition(" ")
        if kind == "search":
            length = int(rest)
        elif kind == "length":
            length = None
        elif kind == "reads" and length:
            for left, low in enumerate(ast.literal_eval(rest)):
                if low >= 0:
                    layers += 1
                    if left > length or low < covers["exact"].demand - covers["exact"].from_root[length - left]:
                        below.append((length, left, low))
    return layers, below


def pct(a, b):
    return f"{100 * a / b:.1f}%" if b else "-"


def interval(pairs, statistic):
    rng = random.Random(1)
    values = sorted(statistic(rng.choices(pairs, k=len(pairs))) for _ in range(4000))
    return values[100], values[-101]


total_ratio = lambda pairs: 100 * (sum(b for _, b in pairs) / sum(a for a, _ in pairs) - 1)
mean_ratio = lambda pairs: 100 * (math.exp(statistics.fmean(math.log(b / a) for a, b in pairs)) - 1)

failed = [(r["craft"], k, x["answer"]) for r in rows for k, x in r["runs"].items() if x.get("failed") or x["answer"] in ("Interrupted", "OutOfMemory")]
print("crafts", len(rows), "failed", failed)
print("runs with Callgrind or with logged reads that do other work:", [(r["craft"], k) for r in rows for k, x in r["runs"].items() if x.get("repeats") is False])
for size in ["top", "range"]:
    print(size, "other quality, steps or duration:", [(r["craft"], r["runs"]["whole"]["answer"], r["runs"][size]["answer"]) for r in rows if r["runs"]["whole"]["answer"] != r["runs"][size]["answer"]],
          "other actions:", sum(r["runs"]["whole"]["actions"] != r["runs"][size]["actions"] for r in rows))
layers = below = 0
for r in rows:
    a, b = check_reads(r["runs"]["reads"]["log"])
    layers += a
    below += len(b)
    if b:
        print("reads below the range:", r["craft"], b[:5])
print("layers read", layers, "below the range", below)

for name, crafts in groups.items():
    print(f"\n## {name}, {len(crafts)} crafts")
    data = [(r, *replay(r["runs"]["whole"]["log"])) for r in crafts]
    data = [x for x in data if x[1]]
    counts = [r["runs"]["whole"]["instructions"] for r in crafts]
    total, extend = sum(x["total"] for x in counts), sum(x["extend"] for x in counts)
    print(f"instructions {total / 1e9:.1f} G, in extend {extend / 1e9:.1f} G = {pct(extend, total)}, median craft {statistics.median(100 * x['extend'] / x['total'] for x in counts):.1f}%")
    cells = sum(t.cells for _, _, ts, *_ in data for t in ts)
    made = [(r, c, t) for r, c, ts, *_ in data for t in ts if t.maker == "replace"]
    replaced = sum(t.cells for *_, t in made)
    print(f"tables {sum(len(ts) for _, _, ts, *_ in data)}, cells {cells / 1e6:.1f} M; replaced: {len(made)} tables in {len({r['craft'] for r, *_ in made})} crafts, {replaced / 1e6:.1f} M cells = {pct(replaced, cells)}")
    if made:
        at_birth = [(t.needed(c, "range", t.made), t.cells) for _, c, t in made]
        print("  lengths searched with each replaced table:", sorted(sum(n >= t.made for n in t.lengths) for *_, t in made),
              "extended to a longer length:", sum(t.last > t.made for *_, t in made))
        first = [(sum(t.layer / (c[t.shape].demand + 1) * c[t.shape].width(k, t.made, "range") for k in range(t.made + 1)), t.layer * (t.made + 1)) for _, c, t in made]
        print("  inside the range at the first length", pct(sum(a for a, _ in first), sum(b for _, b in first)),
              "and with all lengths", pct(sum(t.needed(c, "range") for _, c, t in made), replaced))
        for r, c, t in made:
            print("   ", r["craft"], "made at", t.made, "last", t.last, "dropped", t.dropped, f"{t.cells / 1e6:.1f} M", pct(t.needed(c, "range"), t.cells))
    for label, kind, only in [("replaced, both limits", "range", "replace"), ("all, upper limit", "top", None), ("all, both limits", "range", None)]:
        avoid = saved = 0
        shares = []
        for r, c, ts, *_ in data:
            mine = sum(t.cells for t in ts)
            a = sum(t.cells - t.needed(c, kind) for t in ts if only in (None, t.maker))
            x = r["runs"]["whole"]["instructions"]
            avoid += a
            saved += a / mine * x["extend"] if mine else 0
            shares.append(100 * a / mine * x["extend"] / x["total"] if mine else 0)
        print(f"  {label}: avoidable {avoid / 1e6:.1f} M cells = {pct(avoid, cells)}, saving at most {saved / 1e9:.2f} G = {pct(saved, total)}, median craft {statistics.median(shares):.1f}%")
    facts = collections.Counter()
    for *_, f, _, _ in data:
        facts.update({k: 1 for k in f})
    print("  crafts with each event:", dict(facts))
    peaks = [(p / 2**20, r["runs"]["whole"]["peak"] / 2**20) for r, _, _, _, p, _ in data]
    print(f"  peak of the tables: median {statistics.median(p for p, _ in peaks):.1f} MiB, max {max(p for p, _ in peaks):.0f} MiB; peak of everything: median {statistics.median(p for _, p in peaks):.1f}, max {max(p for _, p in peaks):.0f} MiB")
    for size in ["top", "range"]:
        other = [r for r in crafts if not r["runs"][size]["same"]]
        if not other:
            print(f"  {size}: no craft builds other tables")
            continue
        pairs, more, lines = [], 0, []
        for r in crafts:
            a, x = r["runs"]["whole"], r["runs"][size]
            base = a["instructions"]["total"]
            new = base if x["same"] else x["instructions"]["total"] - x["instructions"]["covers"]
            pairs.append((base, new))
            if not x["same"]:
                (_, t0, _, _, m0), (_, t1, _, p1, m1) = replay(a["log"]), replay(x["log"])
                more += m1 > m0
                lines.append(f"    {r['craft']} {a['answer']} tables {len(t0)}→{len(t1)}, at once {m0}→{m1}, labels {a['generated']}→{x['generated']}, {base / 1e9:.1f}→{new / 1e9:.1f} G, {100 * (new / base - 1):+.1f}%, peak {a['peak'] / 2**20:.0f}→{x['peak'] / 2**20:.0f} MiB")
        lo, hi = interval(pairs, total_ratio)
        mlo, mhi = interval(pairs, mean_ratio)
        print(f"  {size}: {len(other)} crafts with other tables, {more} with more at once; {sum(a for a, _ in pairs) / 1e9:.1f}→{sum(b for _, b in pairs) / 1e9:.1f} G, {total_ratio(pairs):+.1f}% [{lo:+.1f}, {hi:+.1f}], mean ratio {mean_ratio(pairs):+.1f}% [{mlo:+.1f}, {mhi:+.1f}]")
        print("\n".join(lines))
