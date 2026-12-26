"""fits.py <shard> <shards> <output>: solves the stopped crafts of `steady.csv` with forced tables."""
import json, os, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "web-bench"))
import native

crafts = [line.split()[0] for line in (HERE / "steady.csv").read_text().splitlines()[:15]]
# These need far more than 2 GiB with any columns of 0.3 base progress.
crafts = [c for c in crafts if c.split(",")[0] not in ("930", "812", "538")]
solves = [(c, t) for t in ("priced:2", "priced:1") for c in crafts]
with open(sys.argv[3], "w") as out:
    for craft, table in solves[int(sys.argv[1])::int(sys.argv[2])]:
        os.environ["PROBE_TABLE"] = table
        result = dict(craft=craft, table=table) | native.solve("new", craft)
        out.write(json.dumps(result) + "\n")
        out.flush()
        print(craft, table, result["end"][:300], result.get("seconds"), flush=True)
