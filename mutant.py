"""mutant.py <mistake>: plants a mistake in `split_heart` and requires that its test fails."""
import subprocess, sys
from pathlib import Path

PATH = Path("raphael-solver/src/tropical/horizon/bound.rs")
TEST = "split_heart_matches"
MISTAKES = {
    "none": ("", ""),
    "a use keeps the first copy": ("                    e.child = child;\n", "                    let _ = child;\n"),
    "a pair keeps the first copy": ("                    *pair = after;\n", "                    let _ = after;\n"),
    "the second copy can use it": ("e.limited == Some(Limited::HeartAndSoul)", "false"),
    "a tick returns to the first copy": ("self.tick.push(spent(self.tick[id]));", "self.tick.push(self.tick[id]);"),
}
old, new = MISTAKES[sys.argv[1]]
text = PATH.read_text()
if old:
    assert text.count(old) >= 1, old
    start = text.index("fn split_heart(")
    PATH.write_text(text[:start] + text[start:].replace(old, new, 1))
done = subprocess.run(["cargo", "test", "-p", "raphael-solver", "--lib", "--", TEST], capture_output=True, text=True)
print(done.stdout[-3000:], done.stderr[-3000:])
expected = "1 passed" if not old else "1 failed"
sys.exit(expected not in done.stdout)
