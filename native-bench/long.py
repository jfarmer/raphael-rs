"""long.py <n> <output>: solves craft n of `steady.csv` with each variant on the same machine."""
import json, os, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "web-bench"))
import native

EXTRA = ["1042,", "1180,", "701,", "489,", "996,", "526,100"]
lines = [line.split()[0] for line in (HERE / "steady.csv").read_text().splitlines()]
NEVER = ["1039,", "1085,", "845,", "942,", "538,", "930,"]  # These never fill the finest table.
crafts = [c for c in lines[:15] if not any(c.startswith(x) for x in NEVER)] + [c for c in lines[15:] if any(c.startswith(x) for x in EXTRA)]
with open(sys.argv[2], "w") as out:
    for craft in crafts[int(sys.argv[1])::15]:
        for along in ("cp", "changes"):
            os.environ["PROBE_ALONG"] = along
            result = dict(craft=craft, switch=along) | native.solve("new", craft)
            out.write(json.dumps(result) + "\n")
            out.flush()
            print(craft, along, result["end"][:300], result.get("seconds"), flush=True)
