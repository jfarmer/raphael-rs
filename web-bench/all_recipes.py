"""all_recipes.py <part> <parts> <output>: solves its part of `all_crafts.txt` once with stock and once with Tropical in headless Chrome.
all_recipes.py trial: solves a few crafts with both, and fails unless all solves finish with equal answers.

`all_crafts.txt` is in random order. The number after each craft is the time that both solvers needed together in an
earlier run, in seconds. It is used to give every part the same amount of work, and to solve the short crafts in
batches that share one Chrome. All other solves open a new Chrome.
"""
import heapq, http.server, json, os, statistics, sys, threading, time

import bench

TRIAL = ["620,40,9,80,982,1635,100,0,4", "636,55,7600,21100,308,290,100,0,0", "634,70,82,270,722,1180,100,0,7", "649,45,6900,22100,302,297,100,4,0"]
SHORT = 0.3
BATCH = 25
CHROME_START = 0.9


def read_crafts():
    lines = (bench.HERE / "all_crafts.txt").read_text().splitlines()
    return [(craft, float(seconds)) for craft, seconds in map(str.split, lines)]


def batches(part, parts):
    """The batches of one part. Gives the longest batch that is left to the part with the least work."""
    crafts = read_crafts()
    short = [craft for craft, seconds in crafts if seconds < SHORT]
    work = [(seconds + CHROME_START, [craft]) for craft, seconds in crafts if seconds >= SHORT]
    times = dict(crafts)
    for i in range(0, len(short), BATCH):
        batch = short[i:i + BATCH]
        work.append((CHROME_START + sum(times[x] + 0.2 for x in batch), batch))
    heap = [(0, i, []) for i in range(parts)]
    for i in sorted(range(len(work)), key=lambda i: -work[i][0]):
        seconds, index, mine = heapq.heappop(heap)
        heapq.heappush(heap, (seconds + work[i][0], index, mine + [i]))
    seconds, _, mine = next(x for x in heap if x[1] == part)
    print(f"part {part}: {len(mine)} batches, expected {seconds / 60:.1f} min", flush=True)
    # Back in the random order of the file, so that long and short crafts are mixed.
    return [work[i][1] for i in sorted(mine)]


def trial(port):
    for craft in TRIAL:
        replies = {version: bench.solve(port, version, craft, 1) for version in bench.VERSIONS}
        print(craft, replies, flush=True)
        assert all(x["end"] == "finished" for x in replies.values())
        assert replies["stock"]["answers"] == replies["tropical"]["answers"]
    # Compares one Chrome for all crafts with a new Chrome for each, which solves at once or after a second.
    short = [craft for craft, seconds in read_crafts() if seconds < SHORT][:50]
    ratios = {}
    for version in bench.VERSIONS:
        results = dict(shared=bench.solve_all(port, version, short, 1))
        for name, wait in (("single", 0), ("waiting", 1000), ("single again", 0)):
            results[name] = [bench.solve(port, version, craft, 1, wait) for craft in short]
        assert all(x["end"] == "finished" for replies in results.values() for x in replies)
        assert all([x["answers"] for x in replies] == [x["answers"] for x in results["shared"]] for replies in results.values())
        for name, replies in results.items():
            ratios[version, name] = [x["seconds"][0] / y["seconds"][0] for x, y in zip(replies, results["single"])]
            print(f"{version} {name}: time compared with single {statistics.geometric_mean(ratios[version, name]):.3f}, median {1000 * statistics.median(x['seconds'][0] for x in replies):.1f} ms, "
                  f"total {sum(x['seconds'][0] for x in replies):.2f} s, bytes {statistics.fmean(x['bytes'] for x in replies) / 2**20:.1f} MiB", flush=True)


def main():
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), bench.Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    port = server.server_port
    # The first start of Chrome on a machine is slow, so its result is not kept.
    bench.solve(port, "tropical", TRIAL[0], 1)
    if sys.argv[1] == "trial":
        return trial(port)
    machine = dict(cpu=bench.cpu(), cpus=os.cpu_count())
    mine = batches(int(sys.argv[1]), int(sys.argv[2]))
    with open(sys.argv[3], "w") as out:
        for i, crafts in enumerate(mine):
            for version in bench.VERSIONS if i % 2 else bench.VERSIONS[::-1]:
                for craft, reply in zip(crafts, bench.solve_all(port, version, crafts, 1)):
                    out.write(json.dumps(dict(craft=craft, version=version, **reply, **machine)) + "\n")
                out.flush()
            if i % 25 == 0:
                print(f"{i + 1}/{len(mine)}", flush=True)


if __name__ == "__main__":
    main()
