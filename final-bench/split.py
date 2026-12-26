"""split.py: compares two commits on `crafts.csv`, where each line has a craft and its group.

split.py web <shard> <shards> <output>, split.py native <shard> <shards> <output>, split.py report <web> <native>
"""
import collections, json, random, statistics, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent / "web-bench"), str(HERE.parent / "native-bench")]
import native, solo


def plan(_):
    out = []
    for line in open(HERE / "crafts.csv"):
        craft, group = line.strip().split(";")
        v = craft.split(",")
        out.append((group, "", ",".join(v[:9]), int(v[9]) + 2 * int(v[10]) + 4 * int(v[11])))
    random.Random(0).shuffle(out)
    return out


def report(name, path):
    rows = collections.defaultdict(dict)
    for line in open(path):
        x = json.loads(line)
        rows[x["group"], solo.argument(x["craft"], x["mode"])][x["version"]] = x
    pairs = {k: (r["old"], r["new"]) for k, r in rows.items() if len(r) == 2}
    ends = [k for k, r in pairs.items() if any(x["end"] != "finished" for x in r)]
    pairs = {k: r for k, r in pairs.items() if k not in ends}
    work = lambda x: x["labels"] if "labels" in x else x["work"][0]
    seconds = lambda x: statistics.median(x["seconds"])
    print(f"\n# {name}\n\n{len(rows)} of {len(plan(0))} crafts, {len(ends)} not finished by both: {[k[1] for k in ends]}\n")
    # The last number of an answer is the duration, and two macros can have the same score.
    print("Answers that differ:", [(k[1], a["answers"][0], b["answers"][0]) for k, (a, b) in pairs.items() if a["answers"][0] != b["answers"][0]])
    other = [(k[1], work(a), work(b)) for k, (a, b) in pairs.items() if work(a) != work(b)]
    print(f"\nWork that differs: {len(other)} crafts, {other[:12]}")
    print("\n| Group | Crafts | Old total s | New | Median saved ms | Most saved ms | Most added ms | Median share saved | Most | Most GiB old | new |\n|---|---|---|---|---|---|---|---|---|---|---|")
    for group in sorted({k[0] for k in pairs}):
        mine = [r for k, r in pairs.items() if k[0] == group]
        saved = [1000 * (seconds(a) - seconds(b)) for a, b in mine]
        share = [100 * (1 - seconds(b) / seconds(a)) for a, b in mine]
        gib = [max(r[i]["bytes"] for r in mine) / 2**30 for i in (0, 1)]
        print(f"| {group} | {len(mine)} | {sum(seconds(a) for a, _ in mine):.2f} | {sum(seconds(b) for _, b in mine):.2f} | {statistics.median(saved):.1f} | {max(saved):.0f} | "
              f"{max(0, -min(saved)):.0f} | {statistics.median(share):.1f}% | {max(share):.1f}% | {gib[0]:.2f} | {gib[1]:.2f} |")
    for title, order in (("Largest share saved", lambda r: seconds(r[1]) / seconds(r[0])), ("Most added", lambda r: seconds(r[0]) - seconds(r[1])), ("Most share added", lambda r: seconds(r[0]) / seconds(r[1]))):
        print(f"\n{title}\n")
        for k, (a, b) in sorted(pairs.items(), key=lambda kv: order(kv[1]))[:10]:
            print(f"- `{k[1]}` {k[0]}: {1000 * seconds(a):.0f} → {1000 * seconds(b):.0f} ms, work {work(a)} → {work(b)}, {a['answers'][0]}")


solo.plan = plan
if __name__ == "__main__":
    kind = sys.argv[1]
    if kind == "web":
        solo.SHARDS = int(sys.argv[3])
        solo.run(int(sys.argv[2]), "", sys.argv[4], ["new", "old"])
    elif kind == "native":
        native.main(int(sys.argv[2]), int(sys.argv[3]), "", sys.argv[4])
    else:
        report("Chrome", sys.argv[2])
        report("Native", sys.argv[3])
