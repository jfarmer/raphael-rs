"""profile.py <program> <crafts.json> <machine> <machines> <output>: phase times, labels with stronger comparisons, and instructions of each craft."""
import concurrent.futures, json, os, re, subprocess, sys, tempfile

program, path, machine, machines, output = sys.argv[1:]
jobs = json.load(open(path))["crafts"][int(machine)::int(machines)]
PARTS = dict(
    horizon=r"horizon::shortest_at_full_quality", length=r"HorizonSolver>::fastest_finish", part=r"Frontier>::expand_part",
    expand=r"Checks>::expand", count=r"Checks>::count$", child=r"Checks>::child", allows=r"ChildBound>::allows",
    poor=r"find_poor", prune=r"horizon::prune", extend=r"PriceTable>::extend", contour_bound=r"Query>::build_quality_bound",
    setup=r"shared_actions::<.*(horizon|LayerBound)", check=r"bound_table::check::<.*horizon",
    probe=r"length::count_runs", probe_layer=r"probe::probe_layer",
)


def run(command):
    p = subprocess.run(command, capture_output=True, text=True)
    if p.returncode:
        return dict(answer=f"crash {p.returncode} {p.stderr[-300:]}", failed=True), p.stderr
    return json.loads(p.stdout), p.stderr


def instructions(craft):
    with tempfile.TemporaryDirectory() as folder:
        out = f"{folder}/out"
        reply, log = run(["valgrind", "--tool=callgrind", f"--callgrind-out-file={out}", program, craft, "14000", "1", "0"])
        total = re.search(r"Collected\s*:\s*(\d+)", log)
        if not total:
            return dict(reply, error=log[-300:])
        text = subprocess.run(["callgrind_annotate", "--inclusive=yes", "--threshold=100", out], capture_output=True, text=True).stdout
    names = []
    for line in text.splitlines():
        if m := re.match(r"\s*([\d,]+) \([ \d.]+%\)\s+\S*?:(.*?)(?: \[.*)?$", line):
            names.append((int(m[1].replace(",", "")), m[2]))
    parts = {part: max((n for n, name in names if re.search(pattern, name)), default=0) for part, pattern in PARTS.items()}
    return dict(answer=reply["answer"], actions=reply["actions"], expanded=reply["expanded"], total=int(total[1]), parts=parts, top=names[:60])


def one(job, kind):
    if kind == "callgrind":
        return instructions(job["craft"])
    return run([program, job["craft"], "3000", "1", str(kind)])[0]


for i, job in enumerate(jobs):
    job["runs"] = {"four": run([program, job["craft"], "3000", "4", "0"])[0]}
print("phase times done", flush=True)
with open(output, "w") as out, concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
    waiting = {pool.submit(one, job, kind): (job, kind) for job in jobs for kind in [0, 1, 2, 3, "callgrind"]}
    for done in concurrent.futures.as_completed(waiting):
        job, kind = waiting[done]
        job["runs"][str(kind)] = done.result()
        print(job["craft"], kind, done.result().get("total"), flush=True)
        if len(job["runs"]) == 6:
            print(json.dumps(job), file=out, flush=True)
