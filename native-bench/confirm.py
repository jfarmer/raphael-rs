"""confirm.py <index> <output>: solves one craft on which Tropical failed and stock did not, twice with each program.

`new` is the version that the climb used, and `old` is the version in the second line of `commits`. A solve may
use 240 seconds and 8 GiB. The order of the programs changes between the repeats.
"""
import json, subprocess, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
CRAFTS = [
    "770,25,8448,8160,185,221,100,0,3,1,0,0", "779,35,8000,22000,205,178,100,0,3,1,0,0",
    "768,50,9800,27900,237,208,100,0,3,1,0,0", "783,50,9800,27900,243,313,100,0,3,1,0,0",
    "781,65,12000,32300,331,173,100,0,3,1,0,0",
]
craft, runs = CRAFTS[int(sys.argv[1])], [("new", "tropical"), ("old", "tropical"), ("new", "stock")]
with open(sys.argv[2], "w") as out:
    for order in (runs, runs[::-1]):
        for program, solver in order:
            done = subprocess.run([HERE / program, craft, solver, "240", str(8 << 30)], capture_output=True, text=True)
            row = dict(craft=craft, program=program, solver=solver, **(json.loads(done.stdout) if done.returncode == 0 else dict(end=done.stderr[-300:])))
            out.write(json.dumps(row) + "\n")
            print(row, flush=True)
