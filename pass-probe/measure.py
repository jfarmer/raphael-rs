"""measure.py <program without the probe> <program> <crafts.json> <machine> <machines> <output>: solves each craft in new processes, one at a time.

base: without the probe. off, count, time: with the probe in that mode. The versions run in rotated order, three rounds with 4 threads.
one: `time` with 1 thread. keep: `time` with an allocator that keeps freed memory, as WebAssembly does."""
import json, sys
from select_crafts import LIMIT, run

KEEP = dict(MALLOC_MMAP_MAX_="0", MALLOC_TRIM_THRESHOLD_="100000000000", MALLOC_ARENA_MAX="1")
base, probe, path, machine, machines, output = sys.argv[1:]
jobs = json.load(open(path))["crafts"][int(machine)::int(machines)]
cpu = next(x.split(":")[1].strip() for x in open("/proc/cpuinfo") if x.startswith("model name"))
four = dict(RAYON_NUM_THREADS="4")
with open(output, "w") as out:
    for i, job in enumerate(jobs):
        craft, runs = job["craft"], dict(base=[], off=[], time=[])
        for turn in range(3):
            order = ["base", "off", "time"]
            for name in order[turn:] + order[:turn]:
                program = base if name == "base" else probe
                runs[name].append(run([program, craft, LIMIT, name], **four))
        runs["count"] = [run([probe, craft, LIMIT, "count"], **four)]
        runs["keep"] = [run([probe, craft, LIMIT, "time"], **four, **KEEP)]
        runs["one"] = [run([probe, craft, LIMIT, "time"], RAYON_NUM_THREADS="1")]
        print(json.dumps(dict(job, cpu=cpu, machine=int(machine), runs=runs)), file=out, flush=True)
        print(i + 1, "of", len(jobs), craft, flush=True)
