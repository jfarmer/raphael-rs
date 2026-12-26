"""timers.py <source>: makes the solver print the time of each planning step of Contour's table."""
import sys
from pathlib import Path

STEPS = [("offsets", "let offset = costs.offsets()?;"),
         ("limits", "let hi = schedule.limits(&costs);"),
         ("packing", "let filled = index.rows()?;"),
         ("planning", "let index = self.reindex(grid)?;")]

path = Path(sys.argv[1]) / "raphael-solver/src/tropical/contour/bound/schedule.rs"
text = path.read_text()
for name, line in STEPS:
    assert text.count(line) == 1, line
    text = text.replace(line, f'let timer = web_time::Instant::now(); {line} eprintln!("timer {name} {{}}", timer.elapsed().as_secs_f64());')
path.write_text(text)
