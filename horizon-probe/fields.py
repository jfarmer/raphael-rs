"""fields.py <program> <crafts.json> <machine> <machines> <output>: labels with each field alone and with each field left out."""
import concurrent.futures, json, os, subprocess, sys

program, path, machine, machines, output = sys.argv[1:]
jobs = json.load(open(path))["crafts"][int(machine)::int(machines)]
ALL = 511
CP, QUALITY, SLOW, SWAP = 512, 1024, 2048, 4096
variants = [0, ALL, ALL | CP, ALL | CP | QUALITY, ALL | CP | QUALITY | SLOW, ALL & ~64 & ~128, SWAP, SWAP | ALL, SWAP | 1, SWAP | ALL | CP | QUALITY | SLOW]


def one(craft, variant):
    p = subprocess.run([program, craft, "3000", "1", str(variant)], capture_output=True, text=True)
    if p.returncode:
        return dict(answer=f"crash {p.returncode} {p.stderr[-300:]}", failed=True)
    r = json.loads(p.stdout)
    r.pop("lengths")
    return r


with open(output, "w") as out, concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
    waiting = {pool.submit(one, job["craft"], v): (job, v) for job in jobs for v in variants}
    for done in concurrent.futures.as_completed(waiting):
        job, v = waiting[done]
        job.setdefault("runs", {})[str(v)] = done.result()
        if len(job["runs"]) == len(variants):
            print(json.dumps(job), file=out, flush=True)
            print(job["craft"], flush=True)
