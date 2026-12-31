"""select6.py <program> <output>: takes the first 40 of the 1,000 extra crafts, in their random order, that build at least three tables in `Bound::build`, and writes all six groups."""
import concurrent.futures, json, os, sys
from pathlib import Path
from count import solve

HERE = Path(__file__).resolve().parent
sample = json.loads((HERE / "sample.json").read_text())
more = sample.pop("more")
with concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
    results = list(pool.map(lambda craft: solve(sys.argv[1], craft, "proposed"), more))
tables = [sum(x.startswith("table") for x in r["notes"]) for r in results]
print("tables:", {n: tables.count(n) for n in sorted(set(tables))})
sample["three tables"] = [c for c, n in zip(more, tables) if n >= 3][:40]
print("group 6:", len(sample["three tables"]))
crafts = [dict(group=g, craft=c) for g, v in sample.items() for c in v]
Path(sys.argv[2]).write_text(json.dumps(dict(crafts=crafts, tables=dict(zip(more, tables))), indent=0))
