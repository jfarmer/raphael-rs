"""Export only committed source and add the same benchmark member to each workspace."""
import shutil
import subprocess
import sys
import tarfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent
REVISIONS = {
    "dense": "aaac4e06587d6516d5d9cd546623ecf7a28d8a10",
    "packed": "a1ec5cc982e5ce514cf6190e5dfdd6344748b5ed",
    "trim": "9b49b40ce752b0632b0a63ed56de8bc90f7a8dc9",
    "batch": "d420ca92d81876327c9bfaa078afce5b97ee1886",
    "view": "02464fed9acebd0065cec7b38127cb86217b4134",
    "size": "66d833ac90ebc2f390214330d24e3aca2a105e37",
    "combined": "66d833ac90ebc2f390214330d24e3aca2a105e37"
}
BASES = {"dense", "packed", "combined"}


def prepare(version, directory):
    directory.mkdir(parents=True)
    source = REVISIONS[version if version in BASES else "packed"]
    with subprocess.Popen(
        ["git", "-C", str(ROOT.parent), "archive", source, "--", ".", ":(exclude)solver-bench"],
        stdout=subprocess.PIPE,
    ) as archive:
        with tarfile.open(fileobj=archive.stdout, mode="r|") as tree:
            tree.extractall(path=directory, filter="data")
        assert archive.wait() == 0
    patches = () if version in BASES else (version,)
    if version == "selected":
        patches = ("trim", "view")
    for patch in patches:
        change = REVISIONS[patch]
        diff = subprocess.check_output(
            ["git", "-C", str(ROOT.parent), "diff", change + "^", change, "--", "dp-tables", "raphael-solver"]
        )
        subprocess.run(["git", "apply", "--no-index", "-"], cwd=directory, input=diff, check=True)
    shutil.copytree(ROOT / "runner", directory / "solver-bench")
    manifest = directory / "Cargo.toml"
    text = manifest.read_text()
    assert text.count("members = [") == 1
    manifest.write_text(text.replace("members = [", 'members = [\n    "solver-bench",'))
    with (directory / "Cargo.lock").open("a") as lock:
        lock.write("""
[[package]]
name = "solver-bench"
version = "0.0.0"
dependencies = [
 "gloo-timers",
 "log",
 "pollster",
 "raphael-sim",
 "raphael-solver",
 "rayon",
 "wasm-bindgen",
 "wasm-bindgen-futures",
 "wasm-bindgen-rayon",
 "web-sys",
 "web-time",
]
""")


if __name__ == "__main__":
    prepare(sys.argv[1], Path(sys.argv[2]).resolve())
