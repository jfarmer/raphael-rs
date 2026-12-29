"""slower.py <part> <output>: solves a quarter of `slower.txt` once with both solvers. The part is 4 * round + quarter.

`slower.txt` has the crafts that took longer with Tropical than with stock in one run of every recipe. The number after
each craft is the time of both solvers together in that run, in seconds.
"""
import http.server, json, os, random, sys, threading

import bench

SHORT = 0.3
BATCH = 25
# Chrome is still busy when a page has just loaded.
WAIT = 300


def main():
    round, quarter = divmod(int(sys.argv[1]), 4)
    crafts = [line.split() for line in (bench.HERE / "slower.txt").read_text().splitlines()][quarter::4]
    random.Random(round).shuffle(crafts)
    short = [craft for craft, seconds in crafts if float(seconds) < SHORT]
    batches = [short[i:i + BATCH] for i in range(0, len(short), BATCH)]
    batches += [[craft] for craft, seconds in crafts if float(seconds) >= SHORT]
    random.Random(round).shuffle(batches)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), bench.Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    port = server.server_port
    # The first start of Chrome on a machine is slow, so its result is not kept.
    bench.solve_all(port, "tropical", crafts[0][:1], 1)
    with open(sys.argv[2], "w") as out:
        for i, batch in enumerate(batches):
            for version in bench.VERSIONS if (i + round) % 2 else bench.VERSIONS[::-1]:
                for craft, reply in zip(batch, bench.solve_all(port, version, batch, 1, WAIT)):
                    out.write(json.dumps(dict(craft=craft, version=version, round=round, cpu=bench.cpu(), **reply)) + "\n")


if __name__ == "__main__":
    main()
