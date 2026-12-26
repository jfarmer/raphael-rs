"""each.py <output>: solves each craft of `crafts` with each program in `bin`, in a new process each time.

The programs take turns, and each round starts with another one.
"""
import json, sys
from pathlib import Path
import native, bench

ROUNDS = 12
programs = sorted(p.name for p in (native.HERE / "bin").iterdir())
with open(sys.argv[1], "w") as out:
    for craft in (native.HERE / "crafts").read_text().split():
        for i in range(ROUNDS):
            first = i * 5 % len(programs)
            for name in programs[first:] + programs[:first]:
                x = native.solve("bin/" + name, craft)
                out.write(json.dumps(dict(craft=craft, round=i, program=name, cpu=bench.cpu()) | x) + "\n")
        out.flush()
        print(craft, flush=True)
