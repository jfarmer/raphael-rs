"""Solves the hard crafts with Steady Hand charges with each switch of the probe (`tropical/probe.rs`).

steady.py run <shard> <shards> <output>, steady.py report <results>...
"""
import collections, json, os, statistics, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "web-bench"))
import native

SWITCHES = [0, 1, 3, 4, 7, 8, 64, 128, "floor"]


def solves():
    for line in (HERE / "steady.csv").read_text().splitlines():
        craft, answer = line.split()
        for switch in SWITCHES:
            if switch != "floor" or answer != "-":
                yield craft, switch, answer


def report(rows):
    crafts = collections.defaultdict(dict)
    for x in rows:
        crafts[x["craft"]][str(x["switch"])] = x
    done = lambda x: x["end"] == "finished"
    print("| Switch | Crafts | Finished | Newly finished | Median label ratio | Labels, both finished | Seconds, both finished | Other answers |\n|---|---|---|---|---|---|---|---|")
    for s in map(str, SWITCHES):
        pairs = [(v["0"], v[s]) for v in crafts.values() if "0" in v and s in v]
        both = [(a, b) for a, b in pairs if done(a) and done(b)]
        total = lambda f: f"{sum(f(a) for a, _ in both):.4g} -> {sum(f(b) for _, b in both):.4g}"
        print(f"| {s} | {len(pairs)} | {sum(done(b) for _, b in pairs)} | {sum(done(b) and not done(a) for a, b in pairs)} | "
              f"{statistics.median(b['work'][0] / a['work'][0] for a, b in both):.3f} | {total(lambda x: x['work'][0])} | {total(lambda x: x['seconds'])} | "
              f"{sum(a['answer'] != b['answer'] for a, b in both)} |")


if sys.argv[1] == "run":
    with open(sys.argv[4], "w") as out:
        for craft, switch, answer in list(solves())[int(sys.argv[2])::int(sys.argv[3])]:
            os.environ["PROBE"] = "0" if switch == "floor" else str(switch)
            os.environ.pop("PROBE_FLOOR", None)
            if switch == "floor":
                os.environ["PROBE_FLOOR"] = answer
            result = dict(craft=craft, switch=switch) | native.solve("new", craft)
            out.write(json.dumps(result) + "\n")
            out.flush()
            print(craft, switch, result["end"][:200], result.get("seconds"), flush=True)
else:
    report([json.loads(line) for path in sys.argv[2:] for line in open(path)])
