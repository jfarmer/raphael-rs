"""measure.py <program without the probe> <program> <crafts.json> <machine> <machines> <output>: solves each craft in new processes, one at a time.

base: without the probe. time: with timers. Both with 4 threads in rotated order. one: timers with 1 thread. count: counts.
variants: times the other ways to prune on copies of the same labels, with 1 thread. The last three only for crafts that search in Contour."""
import json, os, subprocess, sys

LIMIT = "600"
base, probe, path, machine, machines, output = sys.argv[1:]
jobs = json.load(open(path))["crafts"][int(machine)::int(machines)]
cpu = next(x.split(":")[1].strip() for x in open("/proc/cpuinfo") if x.startswith("model name"))


def run(mode, threads):
    program = base if mode == "base" else probe
    p = subprocess.run([program, job["craft"], LIMIT, mode], env=dict(os.environ, RAYON_NUM_THREADS=threads), capture_output=True, text=True)
    if p.returncode:
        return dict(answer=f"crash {p.returncode} {p.stderr[-300:]}", failed=True)
    return json.loads(p.stdout)


with open(output, "w") as out:
    for i, job in enumerate(jobs):
        runs = dict(base=[], time=[])
        for turn in range(2):
            for mode in ["base", "time"][:: 1 - 2 * turn]:
                runs[mode].append(run(mode, "4"))
        if job["passes"]:
            runs["one"] = [run("time", "1")]
            runs["count"] = [run("count", "4")]
            runs["variants"] = [run("variants", "1")]
        print(json.dumps(dict(job, cpu=cpu, machine=int(machine), runs=runs)), file=out, flush=True)
        print(i + 1, "of", len(jobs), job["craft"], flush=True)
