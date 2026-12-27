"""all_recipes.py <part> <parts> <output>: solves its part of `all_crafts.txt` once with stock and once with Tropical in headless Chrome.
all_recipes.py trial: solves a few crafts with both, and fails unless all solves finish with equal answers.

Every solve opens a new Chrome with an empty profile, as in `bench.py`. `all_crafts.txt` is in random order.
"""
import http.server, json, os, sys, threading

import bench

TRIAL = ["620,40,9,80,982,1635,100,0,4", "636,55,7600,21100,308,290,100,0,0", "634,70,82,270,722,1180,100,0,7", "649,45,6900,22100,302,297,100,4,0"]


def main():
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), bench.Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    # The first start of Chrome on a machine is slow, so its result is not kept.
    bench.solve(server.server_port, "tropical", TRIAL[0], 1)
    if sys.argv[1] == "trial":
        for craft in TRIAL:
            replies = {version: bench.solve(server.server_port, version, craft, 1) for version in bench.VERSIONS}
            print(craft, replies, flush=True)
            assert all(x["end"] == "finished" for x in replies.values())
            assert replies["stock"]["answers"] == replies["tropical"]["answers"]
        return
    part, parts = int(sys.argv[1]), int(sys.argv[2])
    crafts = (bench.HERE / "all_crafts.txt").read_text().split()[part::parts]
    machine = dict(cpu=bench.cpu(), cpus=os.cpu_count())
    with open(sys.argv[3], "w") as out:
        for i, craft in enumerate(crafts):
            for version in bench.VERSIONS if i % 2 else bench.VERSIONS[::-1]:
                reply = bench.solve(server.server_port, version, craft, 1)
                out.write(json.dumps(dict(craft=craft, version=version, **reply, **machine)) + "\n")
                out.flush()
            if i % 25 == 0:
                print(f"{i + 1}/{len(crafts)}", flush=True)


if __name__ == "__main__":
    main()
