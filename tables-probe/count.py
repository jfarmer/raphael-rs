"""count.py <program> <program that counts> <crafts.json> <machine> <machines> <output>: the price tables of each craft.

One thread. `base` has the instructions of each phase. `count` has the counts of the moves and of the children of each table.
`most N` allows at most N tables in Bound::build, if the base builds more. A run gets ten times the seconds of the base, and at least 20.
Its instructions are counted if it takes at most four times as long as the base, or 5 s more."""
import concurrent.futures, json, os, re, subprocess, sys, tempfile

LIMIT = 3600
PHASES = dict(
    horizon="shortest_at_full_quality", build="price_bound", graph="PriceGraph>?::new", new_table="PriceTable>?::new", propose="PriceTables>?::propose",
    classes="Classes>?::search", first="fill_build_first", second="fill_build_second", third="fill_build_third", later="fill_build_later",
    search_first="fill_search_first", search_later="fill_search_later", length="fastest_finish", expand="Checks>?::expand", count="Checks>?::count_labels",
    prune="horizon::prune", plan="PlannedBound>?::new", contour_fill="PlannedBound>?::build", contour="best_at_any_length")


def run(command):
    p = subprocess.run(command, capture_output=True, text=True)
    if p.returncode:
        return dict(answer=f"crash {p.returncode} {p.stderr[-300:]}", log=[], actions="", failed=True), p.stderr
    return json.loads(p.stdout), p.stderr


def instructions(program, craft, most):
    with tempfile.TemporaryDirectory() as folder:
        out = f"{folder}/out"
        reply, log = run(["valgrind", "--tool=callgrind", f"--callgrind-out-file={out}", program, craft, str(LIMIT), str(most)])
        total = re.search(r"Collected\s*:\s*(\d+)", log)
        if not total:
            return None
        lines = subprocess.run(["callgrind_annotate", "--inclusive=yes", "--threshold=100", out], capture_output=True, text=True).stdout.splitlines()
    counts = dict(total=int(total[1]), same_labels=reply.get("expanded"))
    for phase, name in PHASES.items():
        found = [int(m[1].replace(",", "")) for x in lines if re.search(name, x) and (m := re.match(r"\s*([\d,]+)", x))]
        counts[phase] = max(found, default=0)
    return counts


def count(program, counting, job):
    craft = job["craft"]
    base = run([program, craft, str(LIMIT), "99"])[0]
    base["instructions"] = instructions(program, craft, 99)
    runs = dict(base=base, count=run([counting, craft, str(LIMIT), "99"])[0])
    built = sum(x.startswith("new") and " build " in x for x in base["log"])
    for most in [1, 2, 3, 5]:
        if most >= built:
            break
        limit = max(20, int(10 * base["seconds"]) + 1)
        reply = run([program, craft, str(limit), str(most)])[0]
        if reply.get("seconds", 1e9) <= max(4 * base["seconds"], base["seconds"] + 5):
            reply["instructions"] = instructions(program, craft, most)
        runs[f"most {most}"] = reply
    return dict(job, runs=runs)


if __name__ == "__main__":
    program, counting, path, machine, machines, output = sys.argv[1:]
    jobs = json.load(open(path))["crafts"][int(machine)::int(machines)]
    with open(output, "w") as out, concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
        for i, done in enumerate(concurrent.futures.as_completed([pool.submit(count, program, counting, job) for job in jobs])):
            result = done.result()
            print(json.dumps(result), file=out, flush=True)
            print(i + 1, "of", len(jobs), result["craft"], flush=True)
