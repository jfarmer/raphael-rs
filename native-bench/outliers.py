"""outliers.py <output>: solves each craft 30 times in every mode, in a rotating order."""
import json, subprocess, sys

runs = [("base", "base"), ("followup", "followup"), ("base", "base-again")]
with open(sys.argv[1], "w") as out:
    for i in range(30):
        for line in open("native-bench/outliers.txt").read().splitlines():
            for program, name in runs[i % 3:] + runs[:i % 3]:
                r = subprocess.run(["bin/" + program, line.split()[1]], capture_output=True, text=True, check=True)
                x = json.loads(r.stdout)
                out.write(json.dumps({k: x[k] for k in ("craft", "answer", "seconds", "cpu_seconds", "work")} | dict(mode=name, round=i)) + "\n")
