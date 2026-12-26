"""mutant.py <mistake>: plants a mistake in or after `split_heart` and requires that one of its two tests fails."""
import subprocess, sys
from pathlib import Path

PATH = Path("raphael-solver/src/tropical/horizon/bound.rs")
TEST = "split_heart_"
MISTAKES = {
    "none": ("", ""),
    "a use keeps the first copy": ("e.child = spent(e.child);", "let _ = &e.child;"),
    "the second copy can use it": ("copy.single.retain(|e| !uses_heart(e));", ""),
    "the second copy can use it in a pair": ("copy.either.retain(|[e, _]| !uses_heart(e));", ""),
    "a step returns to the first copy": ("child: spent(e.child),", "child: e.child,"),
    "a tick returns to the first copy": ("self.tick.push(spent(self.tick[id]));", "self.tick.push(self.tick[id]);"),
    "copies of the same nodes": ("with_heart_and_soul_available(false)", "with_heart_and_soul_available(true)"),
    "no node limit": ("if shape.nodes > super::NODE_LIMIT {", "if false {"),
    "room for three prices": (">= 4)", ">= 3)"),
    "room for five prices": (">= 4)", ">= 5)"),
}
old, new = MISTAKES[sys.argv[1]]
text = PATH.read_text()
if old:
    assert text.count(old) >= 1, old
    start = text.index("fn split_heart(")
    PATH.write_text(text[:start] + text[start:].replace(old, new, 1))
done = subprocess.run(["cargo", "test", "-p", "raphael-solver", "--lib", "--", TEST], capture_output=True, text=True)
print(done.stdout[-3000:], done.stderr[-3000:])
expected = "2 passed" if not old else "1 failed"
sys.exit(expected not in done.stdout)
