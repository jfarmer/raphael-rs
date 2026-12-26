"""Finds the largest saving from never compiling a Horizon graph that is not used.

ceiling.py run <shard> <shards> <output>, ceiling.py report <results>...

Without Heart and Soul the second graph is not needed. With it, the first graph is discarded. The time of either
depends only on the modes, so this looks for the crafts whose other work is smallest. Each shard solves its crafts
once, and then repeats those with the largest share.
"""
import itertools, json, statistics, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "web-bench"))
import native

BASE = 250
LIMIT = (1300 << 20) // 4 // 124
# (charges, specialist actions, adversarial, backload): nodes at level 100, from region.py. 0 means over 24,000.
MODES = {(0, 0, 1, 0): 6748, (0, 2, 1, 0): 7434, (0, 1, 1, 0): 13491, (0, 3, 1, 0): 14859, (1, 0, 0, 0): 9951, (1, 2, 0, 0): 11036,
         (1, 1, 0, 0): 19901, (1, 3, 0, 0): 22070, (1, 0, 1, 0): 16947, (1, 2, 1, 0): 19208, (1, 2, 1, 1): 19336,
         (1, 1, 1, 0): 0, (1, 3, 1, 0): 0, (1, 3, 1, 1): 0}
REPEATS = 9
WORST = 4


def crafts():
    for (mode, nodes), scale, quality, cp, dur in itertools.product(
            MODES.items(), (1.05, 1.5, 3), (1, 5, 20, 60), (150, 300, 450, 700), (20, 40, 80)):
        # One column covers 0.15 of the base progress. Without a node limit, start at a small craft.
        progress = scale * (0.15 * LIMIT / nodes if nodes else 2)
        charges, mask, adversarial, backload = mode
        yield f"{cp},{dur},{min(65535, round(progress * BASE))},{quality * BASE},{BASE},{BASE},100,{charges},{mask},{adversarial},{backload},0"


def unused(x):
    timers = x.get("timers", {})
    if "second_graph_no_heart" in timers:
        return timers["second_graph_no_heart"]
    return timers.get("first_graph", 0) if "second_graph_heart" in timers else 0


def share(x):
    return unused(x) / x["seconds"] if "seconds" in x else 0


def report(rows):
    print("ends:", {e: sum(x["end"] == e for x in rows) for e in {x["end"] for x in rows}})
    first = [x for x in rows if x["repeat"] == 0]
    print("\n| charges, specialist, adversarial, backload | crafts | with an unused graph | median ms | most ms | median share | largest share | largest share with an answer |\n|---|---|---|---|---|---|---|---|")
    for mode in MODES:
        mine = [x for x in first if tuple(map(int, x["craft"].split(",")[7:11])) == mode]
        hit = [x for x in mine if unused(x)]
        if not hit:
            print(f"| {mode} | {len(mine)} | 0 | | | | | |")
            continue
        ms, shares = [1000 * unused(x) for x in hit], [100 * share(x) for x in hit]
        solved = max((100 * share(x) for x in hit if x["answer"][0].isdigit()), default=0)
        print(f"| {mode} | {len(mine)} | {len(hit)} | {statistics.median(ms):.1f} | {max(ms):.1f} | {statistics.median(shares):.1f}% | {max(shares):.1f}% | {solved:.1f}% |")
    print("\nMedians of the repeated crafts\n")
    repeated = {}
    for x in rows:
        if x["repeat"]:
            repeated.setdefault(x["craft"], []).append(x)
    med = lambda v, f: statistics.median(map(f, v))
    for craft, v in sorted(repeated.items(), key=lambda kv: -med(kv[1], share)):
        print(f"- `{craft}`: {1000 * med(v, unused):.1f} ms of {1000 * med(v, lambda x: x['seconds']):.0f} ms, {100 * med(v, share):.1f}%, {v[0]['answer']}")


if sys.argv[1] == "run":
    with open(sys.argv[4], "w") as out:
        def solve(craft, repeat):
            x = dict(craft=craft, repeat=repeat) | native.solve("new", craft)
            out.write(json.dumps(x) + "\n")
            out.flush()
            return x

        done = [solve(craft, 0) for craft in list(crafts())[int(sys.argv[2])::int(sys.argv[3])]]
        solved = [x for x in done if x.get("answer", "")[:1].isdigit()]
        worst = {x["craft"] for v in (done, solved) for x in sorted(v, key=share, reverse=True)[:WORST]}
        worst |= {x["craft"] for x in sorted((x for x in done if x.get("seconds", 60) < 5), key=unused, reverse=True)[:WORST]}
        for repeat in range(1, REPEATS + 1):
            for craft in sorted(worst):
                solve(craft, repeat)
else:
    report([json.loads(line) for path in sys.argv[2:] for line in open(path)])
