"""count.py <program> <program that logs reads> <crafts.json> <machine> <machines> <output>: logs the price tables of each craft and counts the instructions with Callgrind.

All runs use one thread. `top` and `range` are only counted if they build or drop other tables than `whole`."""
import concurrent.futures, json, os, re, subprocess, sys, tempfile

LIMIT = 3600
PARTS = dict(extend=r"PriceTable>?::extend", covers=r"Covers>?::new")


def run(command):
    p = subprocess.run(command, capture_output=True, text=True)
    if p.returncode:
        return dict(answer=f"crash {p.returncode} {p.stderr[-300:]}", log=[], actions="", failed=True), p.stderr
    return json.loads(p.stdout), p.stderr


def instructions(program, craft, size):
    with tempfile.TemporaryDirectory() as folder:
        out = f"{folder}/out"
        reply, log = run(["valgrind", "--tool=callgrind", f"--callgrind-out-file={out}", program, craft, str(LIMIT), size])
        total = re.search(r"Collected\s*:\s*(\d+)", log)
        if not total:
            return reply, None
        lines = subprocess.run(["callgrind_annotate", "--inclusive=yes", "--threshold=100", out], capture_output=True, text=True).stdout.splitlines()
    counts = dict(total=int(total[1]))
    for part, name in PARTS.items():
        found = [int(m[1].replace(",", "")) for x in lines if re.search(name, x) and (m := re.match(r"\s*([\d,]+)", x))]
        counts[part] = max(found, default=0)
    return reply, counts


KEYS = ["answer", "actions", "generated", "expanded", "cells"]


def tables(reply):
    return [x for x in reply["log"] if x.split()[0] in ("new", "drop", "extend", "length", "search", "shorten")]


def count(program, reads, job):
    craft, runs = job["craft"], {}
    for size in ["whole", "top", "range"]:
        runs[size] = run([program, craft, str(LIMIT), size, "ranges"])[0]
        runs[size]["same"] = size != "whole" and tables(runs[size]) == tables(runs["whole"])
        if not runs[size]["same"]:
            reply, runs[size]["instructions"] = instructions(program, craft, size)
            runs[size]["repeats"] = all(reply.get(k) == runs[size].get(k) for k in KEYS)
    runs["reads"] = run([reads, craft, str(LIMIT), "whole", "ranges"])[0]
    runs["reads"]["repeats"] = all(runs["reads"].get(k) == runs["whole"].get(k) for k in KEYS)
    return dict(job, runs=runs)


if __name__ == "__main__":
    program, reads, crafts, machine, machines, output = sys.argv[1:]
    jobs = json.load(open(crafts))["crafts"][int(machine)::int(machines)]
    with open(output, "w") as out, concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
        for i, done in enumerate(concurrent.futures.as_completed([pool.submit(count, program, reads, job) for job in jobs])):
            result = done.result()
            print(json.dumps(result), file=out, flush=True)
            print(i + 1, "of", len(jobs), result["craft"], flush=True)
