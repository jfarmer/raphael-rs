# Put one mistake into the solver. The test must build and then fail.
import subprocess, sys
P = "raphael-solver/src/tropical/contour/"
MUTANTS = {
    "frozen lookup ignores progress": ("bound.rs", "i32x8::splat(self.progress_needed) - states.progress", "i32x8::splat(self.progress_needed) - states.progress * 0"),
    "frozen lookup ignores quality": ("bound.rs", "earned: earned as u32,", "earned: earned as u32 * 0,"),
    "above the limit there is no bound": ("bound/table.rs", "return Some(u32::from(schedule.scale.target));", "return None;"),
    "the limit excludes its own layer": ("bound/table.rs", "if cell.row.limit() < t {", "if cell.row.limit() <= t {"),
    "no limit check": ("bound/table.rs", "if cell.row.limit() < t {", "if false {"),
    "no row means no bound": ("bound.rs", "None => Some(u32::from(self.table.schedule().scale.target)),", "None => None,"),
    "place without its phase": ("bound/schedule.rs", "phase: self.phase[i],", "phase: 0,"),
    "place without its offset": ("bound/schedule.rs", "offset: self.offset[i],", "offset: 0,"),
    "check without the phase of the child": ("bound/table.rs", "phase - child_phase);", "phase - child_phase * 0);"),
    "packing without the phase of the child": ("bound/schedule.rs", "phase - budget_schedule.phase[child]);", "phase - 0 * budget_schedule.phase[child]);"),
}
if len(sys.argv) == 1:
    import json; print(json.dumps(list(MUTANTS))); sys.exit()
name, old, new = MUTANTS[sys.argv[1]]
s = open(P + name).read(); assert s.count(old) == 1, s.count(old)
open(P + name, "w").write(s.replace(old, new))
test = ["cargo", "test", "-p", "raphael-solver", "--lib"]
subprocess.run(test + ["--no-run"], check=True)
r = subprocess.run(test + ["--", "scalar_and_frozen"], capture_output=True, text=True)
print(r.stdout[-2500:]); assert r.returncode != 0 and "1 failed" in r.stdout, "the test passed"
