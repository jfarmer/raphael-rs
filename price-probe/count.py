"""count.py <program> <crafts.json> <machine> <machines> <output>: solves each craft with the prices of each kind for the second table, and counts the instructions with Valgrind.

All runs use one thread. `ceiling` gets the price of the first run whose table has the lowest bound at the first length that
survives. The instructions are not counted for a kind that has the same second price as `proposed`."""
import ast, concurrent.futures, json, os, re, subprocess, sys, tempfile

LIMIT = 3600
ENV = dict(os.environ, RAYON_NUM_THREADS="1")


def run(command):
    p = subprocess.run(command, env=ENV, capture_output=True, text=True)
    if p.returncode:
        return dict(answer=f"crash {p.returncode} {p.stderr[-300:]}", notes=[], actions="", failed=True), p.stderr
    return json.loads(p.stdout), p.stderr


def solve(program, craft, second, *more):
    return run([program, craft, str(LIMIT), second, *more])[0]


def instructions(program, craft, second):
    with tempfile.NamedTemporaryFile() as out:
        reply, log = run(["valgrind", "--tool=cachegrind", "--cache-sim=no", f"--cachegrind-out-file={out.name}", program, craft, str(LIMIT), second])
    found = re.search(r"I\s+refs:\s+([\d,]+)", log)
    return reply, int(found[1].replace(",", "")) if found else None


def seconds_price(reply):
    tables = [x for x in reply["notes"] if x.startswith("table")]
    return ast.literal_eval(tables[1][tables[1].index("["):tables[1].index("]") + 1]) if len(tables) > 1 else None


def count(program, job):
    craft, runs = job["craft"], {}
    runs["proposed"] = solve(program, craft, "proposed", "detail")
    end = next((x for x in runs["proposed"]["notes"] if x.startswith("end")), None)
    kinds = dict(proposed="proposed")
    if any(x.startswith("check Unknown") for x in runs["proposed"]["notes"]):
        kinds.update(last="last", best="best", converged="converged")
        if end and seconds_price(runs["proposed"]):
            uppers = ast.literal_eval(end[end.index("["):])
            kinds["ceiling"] = ",".join(map(str, min(uppers, key=lambda x: x[1])[0]))
    for kind, second in kinds.items():
        if kind != "proposed":
            runs[kind] = solve(program, craft, second)
        same = kind != "proposed" and seconds_price(runs[kind]) == seconds_price(runs["proposed"])
        runs[kind]["same_price"] = same
        # The search for the converged prices is work that no version would do.
        if kind != "converged" and not same:
            reply, runs[kind]["instructions"] = instructions(program, craft, second)
            keys = ["answer", "actions", "generated", "expanded", "cells"]
            runs[kind]["repeats"] = all(reply.get(k) == runs[kind].get(k) for k in keys)
    return dict(job, runs=runs)


if __name__ == "__main__":
    program, crafts, machine, machines, output = sys.argv[1:]
    jobs = json.load(open(crafts))["crafts"][int(machine)::int(machines)]
    with open(output, "w") as out, concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
        for i, done in enumerate(concurrent.futures.as_completed([pool.submit(count, program, job) for job in jobs])):
            result = done.result()
            print(json.dumps(result), file=out, flush=True)
            print(i + 1, "of", len(jobs), result["craft"], flush=True)
