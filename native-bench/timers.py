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

path = Path(sys.argv[1]) / "raphael-solver/src/tropical" / HORIZON
text = path.read_text()
for old, new in (("match Graph::compile(*settings, axis, Heart::Exact, stop) {",
                  'match { let timer = web_time::Instant::now(); let g = Graph::compile(*settings, axis, Heart::Exact, stop); eprintln!("timer first_graph {}", timer.elapsed().as_secs_f64()); g } {'),
                 ("graph => graph.ok().and_then(|g| {",
                  'graph => graph.ok().and_then(|g| { eprintln!("timer nodes {}", g.shape().nodes); eprintln!("timer columns {}", g.shape().width);')):
    assert text.count(old) == 1, old
    text = text.replace(old, new)
# The second graph can also have too many nodes. Print its time before the error returns.
start = text.index("let g = Graph::compile(*settings, axis, Heart::Priced, stop)?; eprintln!(")
end = text.index("\n", start)
text = text[:start] + text[start:end].replace("stop)?;", "stop);") + " let g = g?;" + text[end:]
path.write_text(text)

# Print the timers that the solver has for its phases.
path = Path(sys.argv[1]) / "raphael-solver/src/utils/mod.rs"
text = path.read_text()
line = "        log::info!(\n            \"Timer "
assert text.count(line) == 1
path.write_text(text.replace(line, '        eprintln!("timer phase:{} {}", self.name.replace(\' \', ""), self.timer.elapsed().as_secs_f64());\n' + line))
