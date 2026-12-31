"""select_crafts.py <program> <crafts.json> <output>: keeps the candidates with the most labels taken back from waiting (40 and 20)."""
import concurrent.futures, json, os, subprocess, sys

LIMIT = "300"


def run(command, **env):
    p = subprocess.run(command, env=dict(os.environ, **env), capture_output=True, text=True)
    if p.returncode:
        return dict(answer=f"crash {p.returncode} {p.stderr[-300:]}", failed=True)
    return json.loads(p.stdout)


def waiting(program, craft):
    r = run([program, craft, LIMIT, "count"], RAYON_NUM_THREADS="2")
    return craft, r["answer"], r.get("passes", 0), sum(t[3][0] for t in r.get("takes", []))


if __name__ == "__main__":
    program, path, output = sys.argv[1:]
    d = json.load(open(path))
    crafts = d["crafts"]
    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        for (group, candidates), keep in zip(d["candidates"].items(), [40, 20]):
            found = sorted(pool.map(lambda c: waiting(program, c), candidates), key=lambda x: -x[3])
            print(group, "candidates with 0, 1 and more passes:", [sum(x[2] == n for x in found) for n in [0, 1]], sum(x[2] > 1 for x in found))
            for x in found[:keep + 5]:
                print(*x)
            crafts += [dict(group=group, craft=x[0]) for x in found[:keep] if x[2] > 1]
    json.dump(dict(crafts=crafts), open(output, "w"), indent=0)
