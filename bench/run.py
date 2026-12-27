"""Run every craft of one part three times with each version, in rotating order."""
import json, os, subprocess, sys

part, parts = int(sys.argv[1]), int(sys.argv[2])
VERSIONS = {
    "base": ("../base/target/release/examples/due_base", {}),
    "prices": ("../prices/target/release/examples/due_base", {}),
    "pack": ("../pack/target/release/examples/due_base", {}),
    "div": ("../div/target/release/examples/due_base", {}),
}
crafts = [(name, craft) for name in ("fresh",)
          for craft in open(f"bench/{name}.txt").read().split()][part::parts]
names = list(VERSIONS)
with open(f"result-{part}.jsonl", "w") as out:
    for turn in range(4):
        for name, craft in crafts:
            open("craft.txt", "w").write(craft + "\n")
            for i in range(len(names)):
                version = names[(i + turn) % len(names)]
                program, env = VERSIONS[version]
                run = subprocess.run([program, version, "craft.txt"], env=dict(os.environ, **env),
                                     capture_output=True, text=True, timeout=600)
                counts = [line.split()[1:] for line in run.stderr.splitlines() if line.startswith("M ")]
                row = {"list": name, "turn": turn, "counts": counts, "run": json.loads(run.stdout)}
                print(json.dumps(row), file=out, flush=True)
