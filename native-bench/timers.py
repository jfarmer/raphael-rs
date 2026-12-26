"""timers.py <source>: makes the solver print the time of each planning step of Contour's table, and of
the second graph of Horizon, separately for crafts with and without Heart and Soul."""
import sys
from pathlib import Path

SCHEDULE = "contour/bound/schedule.rs"
HORIZON = "horizon/bound.rs"
STEPS = [(SCHEDULE, '"offsets"', "let offset = costs.offsets()?;"),
         (SCHEDULE, '"limits"', "let hi = schedule.limits(&costs);"),
         (SCHEDULE, '"packing"', "let filled = index.rows()?;"),
         (SCHEDULE, '"planning"', "let index = self.reindex(grid)?;"),
         (HORIZON, 'if sim.allowed_actions.has(Action::HeartAndSoul) { "second_graph_heart" } else { "second_graph_no_heart" }',
          "let g = Graph::compile(*settings, axis, Heart::Priced, stop)?;")]

for file, name, line in STEPS:
    path = Path(sys.argv[1]) / "raphael-solver/src/tropical" / file
    text = path.read_text()
    assert text.count(line) == 1, line
    path.write_text(text.replace(line, f'let timer = web_time::Instant::now(); {line} eprintln!("timer {{}} {{}}", {name}, timer.elapsed().as_secs_f64());'))
