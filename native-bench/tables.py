"""tables.py <n> <output>: prints the sizes and the repeats of the tables of craft n of `tables.csv`."""
import json, os, subprocess, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
craft = (HERE / "tables.csv").read_text().split()[int(sys.argv[1])]
print(craft, flush=True)
# A table that does not fit in memory ends the program. Keep the lines before that.
with open("log", "w") as log:
    try:
        code = subprocess.run([HERE / "new", craft], stderr=log, stdout=log, env=os.environ | {"PROBE_TABLES": "1"}, timeout=2400).returncode
    except subprocess.TimeoutExpired:
        code = "timeout"
values = {}
for line in open("log"):
    if line.startswith("timer "):
        _, name, value = line.split()
        values[name] = float(value)
        print(name, value)
assert values, open("log").read()[-2000:]
open(sys.argv[2], "w").write(json.dumps(dict(craft=craft, code=code, values=values)) + "\n")
