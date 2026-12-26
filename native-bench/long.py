"""long.py <n> <output>: solves craft n of `steady.csv` with each variant on the same machine."""
import json, os, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "web-bench"))
import native

KEEP = ["975,", "636,", "1082,", "1131,", "1042,", "1180,", "701,", "489,", "996,", "526,100"]
lines = [line.split()[0] for line in (HERE / "steady.csv").read_text().splitlines()]
crafts = [c for c in lines if any(c.startswith(x) for x in KEEP)]
with open(sys.argv[2], "w") as out:
    for craft in crafts[int(sys.argv[1])::10]:
        for along in ("changes",):
            os.environ["PROBE_ALONG"] = along
            result = dict(craft=craft, switch=along) | native.solve("new", craft)
            out.write(json.dumps(result) + "\n")
            out.flush()
            print(craft, along, result["end"][:300], result.get("seconds"), flush=True)
