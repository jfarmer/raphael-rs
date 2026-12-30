"""Export only committed source and add the same benchmark member to each workspace."""
import shutil
import subprocess
import sys
import tarfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent
REVISIONS = {
    "pre": "8f6288235399a4ace0069b842d2e2f9537ed0f57",
    "time": "7820a9b33d099eea9a519e51793906d670f26633",
    "current": "635ceb6865ccf395172db15c2e01ac01cc77caec",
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
