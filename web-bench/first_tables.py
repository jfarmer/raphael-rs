"""first_tables.py <part> <output>: solves a quarter of `first_tables.txt` once with each version. The part is 4 * round + quarter.

`again` is a copy of `old`, so the difference between the two is noise.
"""
import http.server, json, random, sys, threading

import bench

BATCH = 25
# Chrome is still busy when a page has just loaded.
WAIT = 300
VERSIONS = ("old", "new", "again")


def main():
    round, quarter = divmod(int(sys.argv[1]), 4)
    crafts = [line.split() for line in (bench.HERE / "first_tables.txt").read_text().splitlines()][quarter::4]
    random.Random(round).shuffle(crafts)
    groups = dict(crafts)
    batches = [[craft for craft, _ in crafts[i:i + BATCH]] for i in range(0, len(crafts), BATCH)]
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), bench.Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    port = server.server_port
    # The first start of Chrome on a machine is slow, so its result is not kept.
    bench.solve_all(port, "old", batches[0][:1], 1)
    with open(sys.argv[2], "w") as out:
        for i, batch in enumerate(batches):
            first = (i + round) % len(VERSIONS)
            for version in VERSIONS[first:] + VERSIONS[:first]:
                for craft, reply in zip(batch, bench.solve_all(port, version, batch, 1, WAIT)):
                    out.write(json.dumps(dict(craft=craft, group=groups[craft], version=version, round=round, cpu=bench.cpu(), **reply)) + "\n")


if __name__ == "__main__":
    main()
