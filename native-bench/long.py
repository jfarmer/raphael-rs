"""long.py <n> <output>: solves craft n of `steady.csv` with each variant on the same machine."""
import json, os, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "web-bench"))
import native

craft = (HERE / "steady.csv").read_text().splitlines()[int(sys.argv[1])].split()[0]
VARIANTS = {"today": ("probe", {"PROBE": "0"}), "merging": ("probe", {"PROBE": "16"}), "priced": ("finer", {"PROBE_FINEST": "priced"})}
with open(sys.argv[2], "w") as out:
    for name, (program, variables) in VARIANTS.items():
        os.environ.update(variables)
        result = dict(craft=craft, switch=name) | native.solve(program, craft)
        out.write(json.dumps(result) + "\n")
        out.flush()
        print(craft, name, result["end"][:200], result.get("seconds"), flush=True)
