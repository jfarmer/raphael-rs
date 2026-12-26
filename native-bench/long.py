"""long.py <n> <output>: solves craft n of `steady.csv` with each variant on the same machine."""
import json, os, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "web-bench"))
import native

crafts = [line.split()[0] for line in (HERE / "steady.csv").read_text().splitlines()]
os.environ["PROBE_ALONG"] = "changes"
with open(sys.argv[2], "w") as out:
    for craft in crafts[int(sys.argv[1])::15]:
        for charges in ("renewed", "exact"):
            os.environ["PROBE_CHARGES"] = charges
            result = dict(craft=craft, switch=charges) | native.solve("new", craft)
            out.write(json.dumps(result) + "\n")
            out.flush()
            print(craft, charges, result["end"][:300], result.get("seconds"), flush=True)
