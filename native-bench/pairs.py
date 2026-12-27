"""pairs.py <shard> <shards> <output>: solves its share of `pairs.txt` with each program in `bin`, in alternating order."""
import json, os, subprocess, sys
from pathlib import Path

here = Path(__file__).parent
shard, shards = int(sys.argv[1]), int(sys.argv[2])
programs = sorted(Path("bin").iterdir())
with open(sys.argv[3], "w") as out:
    for i, craft in enumerate((here / "pairs.txt").read_text().split()[shard::shards]):
        turn = i % len(programs)
        for program in programs[turn:] + programs[:turn]:
            run = subprocess.run([program, craft], capture_output=True, text=True, env=dict(os.environ, LIMIT="20"))
            reply = json.loads(run.stdout) if run.returncode == 0 else dict(craft=craft, end="failed", answer=run.stderr[-300:])
            out.write(json.dumps(dict(reply, version=program.name)) + "\n")
            out.flush()
