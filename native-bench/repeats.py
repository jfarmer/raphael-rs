"""repeats.py <line> <output>: solves one craft of `count.txt` 15 times with each program, in random order."""
import json, os, random, subprocess, sys
from pathlib import Path

craft = (Path(__file__).parent / "count.txt").read_text().split()[int(sys.argv[1]) - 1]
rng = random.Random(craft)
programs = sorted(Path("bin").iterdir())
with open(sys.argv[2], "w") as out:
    for i in range(16):
        for program in rng.sample(programs, len(programs)):
            run = subprocess.run([program, craft], capture_output=True, text=True, check=True, env=dict(os.environ, LIMIT="60"))
            if i:  # The first round only warms up the machine.
                out.write(json.dumps(dict(json.loads(run.stdout), version=program.name, round=i)) + "\n")
