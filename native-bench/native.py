"""native.py <shard> <shards> <seed> <output>: solves the shard's crafts with the programs `new` and `old`.

The crafts are those of `web-bench/solo.py` with the same seed. Every solve is a new process. The
programs take turns, and the order changes from craft to craft and from one repeat to the next.

If the file `cases` has crafts (one argument of the program on each line), solve only these, with
more repeats and a third program `again`, which is a copy of `old`.
"""
import collections, json, os, subprocess, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "web-bench"))
import bench, solo

REPEATS = 5
# Repeat a craft only while its solves took less than this many seconds.
REPEAT_UNDER = 10
# One repeat has each of the three programs once in each position.
CASE_REPEATS = 5


def solve(version, craft):
    try:
        done = subprocess.run([HERE / version, craft], capture_output=True, text=True, timeout=660)
    except subprocess.TimeoutExpired:
        return dict(end="no reply")
    if done.returncode:
        return dict(end="crashed: " + done.stderr[-400:])
    timers = collections.Counter()
    for line in done.stderr.splitlines():
        if line.startswith("timer "):
            _, name, seconds = line.split()
            timers[name] += float(seconds)
    return json.loads(done.stdout) | dict(timers=timers)


def row(solves):
    timed = [x for x in solves if "seconds" in x]
    return dict(end=solves[-1]["end"], answers=[x["answer"] for x in timed], seconds=[x["seconds"] for x in timed],
                cpu_seconds=[x["cpu_seconds"] for x in timed], bytes=max((x["bytes"] for x in timed), default=None),
                all_bytes=[x["bytes"] for x in timed], threads=timed[0]["threads"] if timed else None,
                work=[x["work"] for x in timed], timers=[x["timers"] for x in timed], cpu=bench.cpu(), cpus=os.cpu_count())


def mixed(craft, i):
    """Yields the results of `new` and `old`."""
    runs = {"new": [], "old": []}
    for repeat in range(REPEATS):
        for version in list(runs)[:: 1 if (i + repeat) % 2 else -1]:
            runs[version].append(solve(version, craft))
        both = [x for v in runs.values() for x in v]
        if any(x["end"] != "finished" for x in both) or sum(x["seconds"] for x in both) > REPEAT_UNDER:
            break
    return runs


def repeated(craft):
    orders = [("new", "old", "again"), ("old", "again", "new"), ("again", "new", "old")]
    runs = {"new": [], "old": [], "again": []}
    for _ in range(CASE_REPEATS):
        for order in orders:
            for version in order:
                runs[version].append(solve(version, craft))
    return runs


def main(shard, shards, seed, output):
    cases = (HERE / "cases").read_text().split() if (HERE / "cases").exists() else []
    if cases:
        mine = [(dict(craft=x), x) for x in cases[shard::shards]]
    else:
        mine = [(dict(group=g, recipe=r, craft=c, mode=m), solo.argument(c, m)) for g, r, c, m in solo.plan(seed)[shard::shards]]
    with open(output, "w") as out:
        for i, (key, craft) in enumerate(mine):
            for version, solves in (repeated(craft) if cases else mixed(craft, i)).items():
                result = key | dict(version=version) | row(solves)
                out.write(json.dumps(result) + "\n")
                out.flush()
                print(f"{i + 1}/{len(mine)} {version} {craft}: {result['end']} {[round(s, 3) for s in result['seconds']]}", flush=True)


if __name__ == "__main__":
    main(int(sys.argv[1]), int(sys.argv[2]), sys.argv[3], sys.argv[4])
