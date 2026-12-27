"""Run every craft of one part three times with each version, in rotating order."""
import json, os, subprocess, sys

part, parts = int(sys.argv[1]), int(sys.argv[2])
VERSIONS = {
    "base": ("../base/target/release/examples/due", {}),
    "remember": ("target/release/examples/due", {}),
    "shorter": ("target/release/examples/due", {"FEWER": "1"}),
}
with open(f"result-{part}.jsonl", "w") as out:
    for name in ("fresh", "easy", "c10"):
        crafts = open(f"bench/{name}.txt").read().split()[part::parts]
        names = list(VERSIONS) if name == "fresh" else ["base", "remember"]
        for turn in range(3):
            for craft in crafts:
                open("craft.txt", "w").write(craft + "\n")
                for i in range(len(names)):
                    version = names[(i + turn) % len(names)]
                    program, env = VERSIONS[version]
                    run = subprocess.run([program, version, "craft.txt"], env=dict(os.environ, SHOW="1", **env),
                                         capture_output=True, text=True, timeout=600)
                    counts = [line.split()[1:] for line in run.stderr.splitlines() if line.startswith("M ")]
                    row = {"list": name, "turn": turn, "counts": counts, "run": json.loads(run.stdout)}
                    print(json.dumps(row), file=out, flush=True)
