"""compare.py <folder of programs> <versions.txt> <crafts.json> <machine> <machines> <output> [versions to count]: compares the versions.

First the time and the peak memory with 4 threads, one solve at a time: three rounds of all versions and the first one again, in rotated order.
Then the instructions with Cachegrind and 1 thread, for crafts that search in several passes and take at most 25 s with 1 thread."""
import concurrent.futures, json, os, re, subprocess, sys, tempfile

folder, versions, path, machine, machines, output, *counted = sys.argv[1:]
names = [l.split()[0] for l in open(versions)]
programs = {n: f"{folder}/{n}" for n in names} | dict(again=f"{folder}/{names[0]}")
jobs = json.load(open(path))["crafts"][int(machine)::int(machines)]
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
    job["cpu"], job["machine"], job["runs"] = cpu, int(machine), {n: [] for n in programs}
    for turn in range(3):
        order = list(programs)
        shift = (i + turn * len(order) // 3) % len(order)
        for name in order[shift:] + order[:shift]:
            job["runs"][name].append(run([programs[name], job["craft"], "300"], 4)[0])
    print(i + 1, "of", len(jobs), job["craft"], flush=True)
with open(output, "w") as out, concurrent.futures.ThreadPoolExecutor(3) as pool:
    waiting = {}
    for job in jobs:
        job["count"] = {}
        if job["instructions"]:
            for name in counted:
                waiting[pool.submit(instructions, job["craft"], name)] = job, name
    for done in concurrent.futures.as_completed(waiting):
        job, name = waiting[done]
        job["count"][name] = done.result()
        print(job["craft"], name, done.result().get("instructions"), flush=True)
    for job in jobs:
        print(json.dumps(job), file=out)
