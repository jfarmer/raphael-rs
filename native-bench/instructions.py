"""instructions.py <directory>: compares the instructions of each program with those of `0-base`, in Markdown.

The directory has the files `<program>.cg` of cachegrind and `<program>.json` of one craft.
"""
import collections, json, re, sys
from pathlib import Path


def counts(path):
    total = collections.Counter()
    name = None
    for line in path.read_text().splitlines():
        if line.startswith("fn="):
            # The hash of the crate and the numbers of impl blocks change with unrelated code.
            name = re.sub(r"::h[0-9a-f]{16}|(?<=Cs)[0-9A-Za-z]+_|(?<=M)s?[0-9a-zA-Z]*_(?=Nt)", "", line[3:])
        elif re.match(r"[0-9+*-]", line):
            total[name] += int(line.split()[1])
    return total


here = Path(sys.argv[1])
runs = {p.stem: counts(p) for p in sorted(here.glob("*.cg"))}
replies = {p.stem: json.loads(p.read_text()) for p in sorted(here.glob("*.json"))}
base = runs["0-base"]
whole = sum(base.values())
print(f"\n## `{here.name}`\n\n| Program | instructions | change | end, answer, work |\n|---|---|---|---|")
for name, run in runs.items():
    x = replies[name]
    print(f"| {name} | {sum(run.values()):,} | {100 * (sum(run.values()) / whole - 1):+.3f}% | {x['end']}, {x['answer']}, {x['work']} |")
print("\n| Function | " + " | ".join(runs) + " |\n|---|" + "---|" * len(runs))
names = {n for run in runs.values() for n in run}
spread = lambda n: max(run[n] for run in runs.values()) - min(run[n] for run in runs.values())
for n in sorted(names, key=spread, reverse=True)[:12]:
    print(f"| `{n[-110:]}` | " + " | ".join(f"{100 * run[n] / whole:.3f}%" for run in runs.values()) + " |")
print("\nLargest functions of 0-base: " + ", ".join(f"`{n[-90:]}` {100 * v / whole:.1f}%" for n, v in base.most_common(6)))
