"""ranges.py <program that counts> <crafts.json> <machine> <machines> <output>: the layer ranges of every table."""
import concurrent.futures, json, os, subprocess, sys

program, path, machine, machines, output = sys.argv[1:]
jobs = json.load(open(path))["crafts"][int(machine)::int(machines)]


def run(job):
    p = subprocess.run([program, job["craft"], "120", "99"], capture_output=True, text=True)
    reply = json.loads(p.stdout) if p.returncode == 0 else dict(answer=p.stderr[-300:], log=[])
    return dict(job, answer=reply["answer"], log=[x for x in reply["log"] if x.startswith(("new", "ranges"))])


with concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool, open(output, "w") as out:
    for result in pool.map(run, jobs):
        print(json.dumps(result), file=out, flush=True)
