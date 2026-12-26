"""native.py <shard> <shards> <seed> <output>: solves the shard's crafts with the programs `new` and `old`.

The crafts are those of `web-bench/solo.py` with the same seed. Every solve is a new process. The two
programs take turns, and the order changes from craft to craft and from one repeat to the next.
"""
import json, os, subprocess, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "web-bench"))
import bench, solo

REPEATS = 5
# Repeat a craft only while its solves took less than this many seconds.
REPEAT_UNDER = 10


def solve(version, craft):
    try:
        done = subprocess.run([HERE / version, craft], capture_output=True, text=True, timeout=90)
    except subprocess.TimeoutExpired:
        return dict(end="no reply")
    if done.returncode:
        return dict(end="crashed: " + done.stderr[-400:])
    return json.loads(done.stdout)


def main(shard, shards, seed, output):
    mine = solo.plan(seed)[shard::shards]
    machine = dict(cpu=bench.cpu(), cpus=os.cpu_count())
    with open(output, "w") as out:
        for i, (group, recipe, craft, mode) in enumerate(mine):
            runs = {"new": [], "old": []}
            for repeat in range(REPEATS):
                for version in list(runs)[:: 1 if (i + repeat) % 2 else -1]:
                    runs[version].append(solve(version, solo.argument(craft, mode)))
                both = [x for v in runs.values() for x in v]
                if any(x["end"] != "finished" for x in both) or sum(x["seconds"] for x in both) > REPEAT_UNDER:
                    break
            for version, solves in runs.items():
                timed = [x for x in solves if "seconds" in x]
                row = dict(group=group, recipe=recipe, craft=craft, mode=mode, version=version, end=solves[-1]["end"],
                           answers=[x["answer"] for x in timed], seconds=[x["seconds"] for x in timed],
                           cpu_seconds=[x["cpu_seconds"] for x in timed], bytes=max((x["bytes"] for x in timed), default=None),
                           threads=timed[0]["threads"] if timed else None, work=[x["work"] for x in timed], **machine)
                out.write(json.dumps(row) + "\n")
                out.flush()
                print(f"{i + 1}/{len(mine)} {version} {solo.argument(craft, mode)}: {row['end']} {[round(s, 3) for s in row['seconds']]}", flush=True)


if __name__ == "__main__":
    main(int(sys.argv[1]), int(sys.argv[2]), sys.argv[3], sys.argv[4])
