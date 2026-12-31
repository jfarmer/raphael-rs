"""compare.py <programs> <crafts.json> <machine> <machines> <output>: solves each craft three times with each version.

One solve at a time, 4 threads, in rotated order. `again` is the same program as `base`."""
import json, os, subprocess, sys, tempfile

folder, path, machine, machines, output = sys.argv[1:]
jobs = json.load(open(path))["crafts"][int(machine)::int(machines)]
programs = dict(base="base", rule="rule", timers="timers", both="both", again="base")
cpu = next(x.split(":")[1].strip() for x in open("/proc/cpuinfo") if x.startswith("model name"))


def run(name, craft):
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        p = subprocess.Popen([f"{folder}/{programs[name]}", craft, "300", "4"], stdout=out, stderr=err)
        _, status, usage = os.wait4(p.pid, 0)
        p.returncode = status
        out.seek(0), err.seek(0)
        if status:
            return dict(answer=f"crash {status} {err.read().decode()[-300:]}", failed=True)
        return dict(json.loads(out.read()), peak=usage.ru_maxrss)


with open(output, "w") as out:
    for i, job in enumerate(jobs):
        order = list(programs)
        job["runs"] = {name: [] for name in order}
        for turn in (i, i + 2, i + 4):
            turn %= len(order)
            for name in order[turn:] + order[:turn]:
                job["runs"][name].append(run(name, job["craft"]))
        print(json.dumps(dict(job, cpu=cpu, machine=int(machine))), file=out, flush=True)
        print(i + 1, "of", len(jobs), job["craft"], flush=True)
