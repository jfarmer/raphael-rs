"""long.py <n> <output>: solves craft n of `steady.csv` with each variant on the same machine."""
import json, os, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "web-bench"))
import native

KEEP = ["975,", "1131,", "636,", "1082,", "1042,", "1180,", "489,", "996,", "701,", "526,100", "758,", "802,"]
lines = [line.split()[0] for line in (HERE / "steady.csv").read_text().splitlines()]
crafts = [c for c in lines if any(c.startswith(x) for x in KEEP)]
with open(sys.argv[2], "w") as out:
    for craft in crafts[int(sys.argv[1])::12]:
        for layout in ("changes", "lines", "lines", "changes", "changes", "lines"):
            os.environ["PROBE_ALONG"] = layout
            result = dict(craft=craft, switch=layout) | native.solve("new", craft)
            out.write(json.dumps(result) + "\n")
            out.flush()
            print(craft, layout, result["end"][:300], result.get("seconds"), flush=True)
            if result["end"] != "finished" and layout == "lines":
                break
