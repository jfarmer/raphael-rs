"""Export only committed source and add the same benchmark member to each workspace."""
import shutil
import subprocess
import sys
import tarfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent
REVISIONS = {
    "local": "050191e2524ebeda49ba85157c3030c55b66c6f6",
    "preview": "ed99be03049cf5b511080495325335be7547269b",
    "port": "6b888fb5300d08a69f493aa4bde0f4484eacfb8f",
}

def prepare(version, directory):
    directory.mkdir(parents=True)
    with subprocess.Popen(
        ["git", "-C", str(ROOT.parent), "archive", REVISIONS[version]], stdout=subprocess.PIPE
    ) as archive:
        with tarfile.open(fileobj=archive.stdout, mode="r|") as tree:
            tree.extractall(path=directory, filter="data")
        assert archive.wait() == 0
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
