"""Solves random crafts over the whole range of stats and modes, to find where Tropical stops working well.

frontier.py run <shard> <shards> <output>, frontier.py report <results>...

Every combination of charges, specialist actions, adversarial and backload mode has the same number of crafts.
The stats are drawn independently, so most crafts are not in the game.
"""
import collections, itertools, json, random, statistics, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "web-bench"))
import native

PER_MODE = 10


def crafts():
    rng = random.Random("frontier")
    for charges, mask, adversarial, backload in itertools.product((0, 1, 3), (0, 1, 2, 3), (0, 1), (0, 1)):
        for _ in range(PER_MODE):
            base_progress, base_quality = rng.randint(190, 400), rng.randint(190, 400)
            # Up to the largest demands of the catalog. Tropical accepts more CP and durability than any craft has.
            progress = min(65535, round(base_progress * 2 ** rng.uniform(0, 7)))
            quality = min(65535, round(base_quality * 2 ** rng.uniform(2, 7.2)))
            values = (rng.randint(400, 1200), 5 * rng.randint(4, 24), progress, quality, base_progress, base_quality, 100, charges, mask, adversarial, backload, 0)
            yield ",".join(map(str, values))


def report(rows):
    for x in rows:
        x["v"] = [int(v) for v in x["craft"].split(",")]
    print("ends:", dict(collections.Counter(x["end"][:80] for x in rows)))
    for title, key in (("charges, adversarial", lambda v: (v[7], v[9])), ("specialist", lambda v: v[8]), ("backload", lambda v: v[10]),
                       ("CP / 200", lambda v: v[0] // 200), ("durability / 30", lambda v: v[1] // 30),
                       ("log2 progress / base", lambda v: (v[2] // v[4]).bit_length()), ("log2 quality / base", lambda v: (v[3] // v[5]).bit_length())):
        print(f"\n| {title} | crafts | not finished | median s | over 10 s | over 2 GiB | over 4 GiB | most GiB |\n|---|---|---|---|---|---|---|---|")
        for k in sorted({key(x["v"]) for x in rows}):
            mine = [x for x in rows if key(x["v"]) == k]
            timed = [x for x in mine if "seconds" in x]
            gib = [x["bytes"] / 2**30 for x in timed]
            print(f"| {k} | {len(mine)} | {sum(x['end'] != 'finished' for x in mine)} | {statistics.median(x['seconds'] for x in timed):.2f} | "
                  f"{sum(x['seconds'] > 10 for x in timed)} | {sum(g > 2 for g in gib)} | {sum(g > 4 for g in gib)} | {max(gib):.2f} |")
    print("\nCrafts without an end, the slowest and the largest\n")
    worst = [x for x in rows if x["end"] != "finished"] + sorted((x for x in rows if x["end"] == "finished"), key=lambda x: -x["seconds"])[:15]
    worst += sorted((x for x in rows if "bytes" in x and x not in worst), key=lambda x: -x["bytes"])[:10]
    for x in worst:
        phases = {k: round(v, 1) for k, v in x.get("timers", {}).items() if k.startswith("phase") and v >= 0.5}
        print(f"- `{x['craft']}` {x['end'][:60]}, {x.get('seconds', 0):.1f} s, {x.get('bytes', 0) / 2**30:.2f} GiB, {x.get('answer')}, {phases}")


if sys.argv[1] == "run":
    with open(sys.argv[4], "w") as out:
        for x in list(crafts())[int(sys.argv[2])::int(sys.argv[3])]:
            out.write(json.dumps(dict(craft=x) | native.solve("new", x)) + "\n")
            out.flush()
else:
    report([json.loads(line) for path in sys.argv[2:] for line in open(path)])
