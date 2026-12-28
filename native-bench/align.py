"""modes.py <shard> <shards> <output>: solves each craft of the shard in every mode, in a rotating order."""
import json, os, subprocess, sys

shard, shards, output = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3]
lines = open("native-bench/unused.txt").read().splitlines()[shard::shards]
with open(output, "w") as out:
    for i, line in enumerate(lines):
        group, craft = line.split()
        runs = [("base", "base"), ("followup", "followup"), ("base", "base-again"), ("base64", "base64"), ("followup64", "followup64"), ("base64", "base64-again")]
        for n, (program, name) in enumerate(runs[i % 6:] + runs[:i % 6]):
            r = subprocess.run(["bin/" + program, craft], capture_output=True, text=True)
            x = json.loads(r.stdout) if r.returncode == 0 else dict(craft=craft, end="crashed", answer=r.stderr[-300:], seconds=0, bytes=0, work="")
            out.write(json.dumps(dict(x, group=group, mode=name)) + "\n")
            out.flush()
            print(group, name, x["end"], round(x["seconds"], 2), craft, flush=True)
