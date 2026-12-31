"""compare.py <base program> <new program> <crafts2.json> <machine> <machines> <output>: compares the two versions.

First the time and the peak memory with 4 threads, one solve at a time: three rounds of base, new and base again in rotated order.
Then the instructions with Cachegrind and 1 thread, for crafts that search in several passes and take at most 25 s with 1 thread."""
import concurrent.futures, json, os, re, subprocess, sys, tempfile

base, new, path, machine, machines, output = sys.argv[1:]
jobs = json.load(open(path))["crafts"][int(machine)::int(machines)]
programs = dict(base=base, new=new, again=base)
cpu = next(x.split(":")[1].strip() for x in open("/proc/cpuinfo") if x.startswith("model name"))


def run(command, threads):
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        p = subprocess.Popen(command, env=dict(os.environ, RAYON_NUM_THREADS=str(threads)), stdout=out, stderr=err)
        _, status, usage = os.wait4(p.pid, 0)
        p.returncode = status
        out.seek(0), err.seek(0)
        log = err.read().decode()
        if status:
            return dict(answer=f"crash {status} {log[-300:]}", failed=True), log
        return dict(json.loads(out.read()), peak=usage.ru_maxrss), log


def instructions(craft, name):
    with tempfile.NamedTemporaryFile() as out:
        reply, log = run(["valgrind", "--tool=cachegrind", "--cache-sim=no", f"--cachegrind-out-file={out.name}", programs[name], craft, "7200"], 1)
    found = re.search(r"I\s+refs:\s+([\d,]+)", log)
    return dict(reply, instructions=int(found[1].replace(",", "")) if found else None)


for i, job in enumerate(jobs):
    job["cpu"], job["machine"], job["runs"] = cpu, int(machine), dict(base=[], new=[], again=[])
    for turn in range(3):
        order = list(programs)
        for name in order[turn:] + order[:turn]:
            job["runs"][name].append(run([programs[name], job["craft"], "300"], 4)[0])
    print(i + 1, "of", len(jobs), job["craft"], flush=True)
with open(output, "w") as out, concurrent.futures.ThreadPoolExecutor(3) as pool:
    waiting = {}
    for job in jobs:
        job["count"] = {}
        if job["instructions"]:
            for name in ["base", "new"]:
                waiting[pool.submit(instructions, job["craft"], name)] = job, name
    for done in concurrent.futures.as_completed(waiting):
        job, name = waiting[done]
        job["count"][name] = done.result()
        print(job["craft"], name, done.result().get("instructions"), flush=True)
    for job in jobs:
        print(json.dumps(job), file=out)
