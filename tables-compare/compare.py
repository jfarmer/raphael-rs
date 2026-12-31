"""compare.py <base program> <new program> <crafts.json> <machine> <machines> <output>: compares two versions.

First the time and the peak memory with 4 threads, one solve at a time: three rounds of base, new and base again in rotated order.
Then the instructions of each function with Cachegrind and one thread."""
import collections, concurrent.futures, json, os, re, subprocess, sys, tempfile

LIMIT = "300"
PARTS = dict(
    fill=r"fill_rows|raise|fill_layer|Earlier|Source<", plan=r"without_beaten|MoveList|moves_of|::earns|possible_moves|::beats|Packing",
    contour=r"tropical::contour|layers::", horizon=r"tropical::horizon", sort=r"sort", memory=r"memset|memcpy|memmove|malloc|free")


def run(command, threads):
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        p = subprocess.Popen(command, env=dict(os.environ, RAYON_NUM_THREADS=str(threads)), stdout=out, stderr=err)
        _, status, usage = os.wait4(p.pid, 0)
        p.returncode = status
        out.seek(0), err.seek(0)
        log = err.read().decode()
        if status:
            return dict(answer=f"crash {status} {log[-300:]}", failed=True), log
        return dict(json.loads(out.read()), resident=usage.ru_maxrss), log


def instructions(program, craft):
    with tempfile.TemporaryDirectory() as folder:
        file = f"{folder}/out"
        reply, log = run(["valgrind", "--tool=cachegrind", "--cache-sim=no", f"--cachegrind-out-file={file}", program, craft, "7200"], 1)
        found = re.search(r"I\s+refs:\s+([\d,]+)", log)
        if not found:
            return reply
        functions, name = collections.Counter(), ""
        for line in open(file):
            if line.startswith("fn="):
                name = line[3:].strip()
            elif line[0].isdigit():
                functions[name] += int(line.split()[1])
    parts = collections.Counter()
    for name, count in functions.items():
        parts[next((part for part, pattern in PARTS.items() if re.search(pattern, name)), "other")] += count
    return dict(reply, instructions=int(found[1].replace(",", "")), parts=parts, top=functions.most_common(12))


def main():
    base, new, path, machine, machines, output = sys.argv[1:]
    jobs = json.load(open(path))["crafts"][int(machine)::int(machines)]
    programs = dict(base=base, new=new, again=base)
    cpu = next(x.split(":")[1].strip() for x in open("/proc/cpuinfo") if x.startswith("model name"))
    for i, job in enumerate(jobs):
        job["cpu"], job["runs"] = cpu, {name: [] for name in programs}
        for turn in range(3):
            order = list(programs)
            for name in order[turn:] + order[:turn]:
                job["runs"][name].append(run([programs[name], job["craft"], LIMIT], 4)[0])
        print(i + 1, "of", len(jobs), job["craft"], *(min(r.get("seconds", 0) for r in runs) for runs in job["runs"].values()), flush=True)
    with concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool, open(output, "w") as out:
        def both(job):
            return dict(job, count={name: instructions(programs[name], job["craft"]) for name in ["base", "new"]})
        for i, done in enumerate(concurrent.futures.as_completed([pool.submit(both, job) for job in jobs])):
            result = done.result()
            print(json.dumps(result), file=out, flush=True)
            print(i + 1, "of", len(jobs), "counted", result["craft"], flush=True)


main()
