"""modes.py <shard> <shards> <output>: solves each craft of the shard in every mode, in a rotating order."""
import json, os, subprocess, sys

shard, shards, output = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3]
lines = open("native-bench/crafts.txt").read().splitlines()[shard::shards]
with open(output, "w") as out:
    for i, line in enumerate(lines):
        group, craft = line.split()
        runs = [("0", "none"), ("1", "quick"), ("2", "all"), ("0", "none-again")]
        for mode, name in runs[i % 4:] + runs[:i % 4]:
            r = subprocess.run(["bin/native-bench", craft], capture_output=True, text=True, env=dict(os.environ, PRICED=mode))
            x = json.loads(r.stdout) if r.returncode == 0 else dict(craft=craft, end="crashed", answer=r.stderr[-300:], seconds=0, bytes=0, work="")
            out.write(json.dumps(dict(x, group=group, mode=name)) + "\n")
            out.flush()
            print(group, name, x["end"], round(x["seconds"], 2), craft, flush=True)
