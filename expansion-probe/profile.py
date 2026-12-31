"""profile.py <measure|orders|cachegrind> <programs> <crafts> <machine> <machines> <output>

measure: base gives the answer, then in rotated order three rounds of base, time, known and known-wide, and one count. 4 threads.
cachegrind: the instructions and simulated cache misses of base by source line, 1 thread, four crafts at once."""
import collections, concurrent.futures, json, os, re, subprocess, sys, tempfile

kind, programs, path, machine, machines, output = sys.argv[1:]
crafts = json.load(open(path))["crafts"]
cpu = next(x.split(":")[1].strip() for x in open("/proc/cpuinfo") if x.startswith("model name"))


def run(command, threads):
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        p = subprocess.Popen(command, env=dict(os.environ, RAYON_NUM_THREADS=str(threads)), stdout=out, stderr=err)
        _, status, usage = os.wait4(p.pid, 0)
        p.returncode = status
        out.seek(0), err.seek(0)
        if status:
            return dict(answer=f"crash {status} {err.read().decode()[-300:]}", failed=True)
        return dict(json.loads(out.read()), peak=usage.ru_maxrss)


def measure(job):
    craft, runs = job["craft"], collections.defaultdict(list)
    first = run([f"{programs}/base", craft, "300"], 4)
    runs["base"].append(first)
    if job["passes"] and first["answer"].count(",") == 2:
        known = first["answer"].rsplit(",", 1)[0]
        modes = ["base", "time", "known", "known-wide"]
        for turn in range(3):
            for mode in modes[turn:] + modes[:turn]:
                command = [f"{programs}/base", craft, "300"] if mode == "base" else [f"{programs}/probe", craft, "300", mode, known]
                runs[mode].append(run(command, 4))
        runs["count"].append(run([f"{programs}/probe", craft, "1200", "count", known], 4))
    return dict(job, cpu=cpu, machine=int(machine), runs=runs)


def orders(job):
    """Two rounds of other ranks, and of one pass that knows a macro with a quarter, a half and all of the base quality less than the best one."""
    craft, runs = job["craft"], collections.defaultdict(list)
    first = run([f"{programs}/probe", craft, "300"], 4)
    if first["answer"].count(",") != 2:
        return dict(job, first=first)
    quality, steps, _ = map(int, first["answer"].split(","))
    base = int(craft.split(",")[5])
    modes = dict(off=["off"], estimate=["estimate"], half=["half"], key=["key"])
    for name, part in [("wide", 0), ("wide-quarter", 0.25), ("wide-half", 0.5), ("wide-one", 1)]:
        known = max(0, quality - round(part * base))
        modes[name] = ["known-wide", f"{known},{steps if part == 0 else 65535}"]
    names = list(modes)
    for turn in range(2):
        for name in names[4 * turn:] + names[:4 * turn]:
            runs[name].append(run([f"{programs}/probe", craft, "300", *modes[name]], 4))
    return dict(job, cpu=cpu, machine=int(machine), runs=runs)


def cachegrind(job):
    with tempfile.NamedTemporaryFile(delete=False) as out:
        pass
    try:
        reply = run(["valgrind", "--tool=cachegrind", "--cache-sim=yes", "--LL=33554432,16,64", f"--cachegrind-out-file={out.name}", f"{programs}/base", job["craft"], "7200"], 1)
        lines, file = collections.Counter(), None
        misses, functions = collections.Counter(), collections.Counter()
        events = []
        for line in open(out.name, errors="replace"):
            if line.startswith("events:"):
                events = line.split()[1:]
            elif line.startswith("fl="):
                file = "/".join(line[3:].strip().split("/")[-3:])
            elif line.startswith("fn="):
                name = line[3:].strip()
            elif line[0].isdigit():
                n, *v = map(int, line.split())
                v = dict(zip(events, v + [0] * len(events)))
                lines[file, n] += v["Ir"]
                functions[file, name] += v["Ir"]
                misses[file, n] += v["DLmr"] + v["DLmw"]
        top = lambda c, k: [[*key, n] for key, n in c.most_common(k)]
        return dict(job, reply=reply, total=sum(lines.values()), misses=sum(misses.values()), lines=top(lines, 600), line_misses=top(misses, 100), functions=top(functions, 150))
    finally:
        os.unlink(out.name)


with open(output, "w") as out:
    if kind == "measure":
        done = map(measure, crafts[int(machine)::int(machines)])
    elif kind == "orders":
        done = map(orders, [job for job in crafts if job["passes"]][int(machine)::int(machines)])
    else:
        # The fastest crafts of each group that search in passes.
        groups = collections.defaultdict(list)
        for job in sorted(crafts, key=lambda x: x["one"]):
            if job["passes"] and job["one"] < 8:
                groups[job["group"]].append(job)
        mine = [job for v in groups.values() for job in v[len(v) // 2:][:8]][int(machine)::int(machines)]
        done = concurrent.futures.ThreadPoolExecutor(4).map(cachegrind, mine)
    for job in done:
        print(json.dumps(job), file=out, flush=True)
        print(job["craft"], job.get("total"), flush=True)
