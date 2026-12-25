"""Solves a few long crafts once with each version on every runner.

repeat.py run <shard> <output>; repeat.py report <results>
"""
import http.server, json, random, statistics, sys, threading

import bench, solo

VERSIONS = ["o2", "o3", "none"]
SEQUENCE = 6
CRAFTS = [
    ("773,25,19800,1100,309,296,100,0,0", 0),
    ("619,60,3856,12323,257,297,100,0,0", 1),
    ("634,65,12000,32300,202,225,100,0,3", 0),
    ("598,60,8500,12893,219,270,100,1,3", 4),
    ("788,60,8500,19500,325,335,100,0,3", 0),
    ("636,55,9700,11600,308,290,100,0,0", 0),
]


def run(shard, output):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), bench.Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    # The first start of Chrome on a machine is slow, so its result is not kept.
    bench.solve(server.server_port, "o2", CRAFTS[-1][0])
    with open(output, "w") as out:
        for i, (craft, mode) in enumerate(CRAFTS):
            first = (shard + i) % len(VERSIONS)
            for version in VERSIONS[first:] + VERSIONS[:first]:
                reply = bench.solve(server.server_port, version, solo.argument(craft, mode))
                out.write(json.dumps(dict(shard=shard, craft=craft, mode=mode, version=version, **reply, cpu=bench.cpu())) + "\n")
                out.flush()
        # Several crafts in one page, twice, to see if the memory keeps growing.
        chosen = random.Random(shard).sample(json.load(open(bench.HERE / "memory_crafts.json")), SEQUENCE)
        reply = bench.solve(server.server_port, "o2", ";".join(solo.argument(craft, mode) for craft, mode, _ in chosen))
        out.write(json.dumps(dict(shard=shard, sequence=chosen, **reply)) + "\n")


def report(results):
    rows, sequences = {}, []
    for line in open(results):
        x = json.loads(line)
        if "sequence" in x:
            sequences.append(x)
            continue
        rows.setdefault((x["craft"], x["mode"]), {}).setdefault(x["shard"], {})[x["version"]] = x
    print("Median time of o2, then the median and range over the runners of time / o2.\n")
    for (craft, mode), runs in rows.items():
        time = lambda x: statistics.median(x["seconds"][1:] or x["seconds"])
        runs = [r for r in runs.values() if len(r) == len(VERSIONS) and all(x["end"] == "finished" for x in r.values())]
        cells = []
        for v in VERSIONS[1:]:
            q = sorted(time(r[v]) / time(r["o2"]) for r in runs)
            cells.append(f"{v} {statistics.median(q):.3f} ({q[0]:.3f} to {q[-1]:.3f})")
        same = len({(a, x["labels"]) for r in runs for x in r.values() for a in x["answers"]}) == 1
        print(f"- {craft} mode {mode}: {statistics.median(time(r['o2']) for r in runs):.2f} s; {'; '.join(cells)}; {'same' if same else 'DIFFERENT'} answers and labels, {len(runs)} runners")

    print("\nMemory in MiB. Alone: the most that one of the crafts needs in a new page. Then after each craft of the first and of the second pass.\n")
    for x in sequences:
        memory = [round(b / 2**20) for b in x["memory"]]
        print(f"- alone {max(b for _, _, b in x['sequence']) >> 20}; {memory[:SEQUENCE]}; {memory[SEQUENCE:]}; {x['end']}; {sum(x['seconds']):.0f} s")


if __name__ == "__main__":
    run(int(sys.argv[2]), sys.argv[3]) if sys.argv[1] == "run" else report(sys.argv[2])
