"""modes.py <shard> <shards> <output>: solves each craft of the shard in every mode, in a rotating order."""
import json, os, subprocess, sys

shard, shards, output = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3]
lines = open("native-bench/crafts.txt").read().splitlines()[shard::shards]
with open(output, "w") as out:
    for i, line in enumerate(lines):
        group, craft = line.split()
        runs = [("base", "none"), ("new", "all"), ("base", "none-again")] * 3
        for n, (program, name) in enumerate(runs[i % 3:] + runs[:i % 3]):
            r = subprocess.run(["bin/" + program, craft], capture_output=True, text=True)
            x = json.loads(r.stdout) if r.returncode == 0 else dict(craft=craft, end="crashed", answer=r.stderr[-300:], seconds=0, bytes=0, work="")
            out.write(json.dumps(dict(x, group=group, mode=name, round=n // 3)) + "\n")
            out.flush()
            if x["end"] != "finished" or "step_lb_stats: StepLbSolverStats { states: 0," in x["work"] and n >= 2:
                break
            print(group, name, x["end"], round(x["seconds"], 2), craft, flush=True)
