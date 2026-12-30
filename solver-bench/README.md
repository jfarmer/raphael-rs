# Comparing the Tropical solver in Chrome and on macOS

The parent snapshots on this benchmark branch contain the complete source needed
to build each solver. All versions use the same simulator, release settings and
GUI thread pool. The runner calls `ensure_initialized(None)` and reports how
many Rayon workers actually run the solve.

| Version | Source | Revision on this branch |
| --- | --- | --- |
| Pre-dp-tables | Last Tropical solver before the table and algebra crates | `8f628823` |
| Time | Explicit fill order, `caa8f4fb` | `7820a9b3` |
| Current | Recurrence rules, `c2712dec` | `635ceb68` |

## Sample and schedule

The 200 settings in `settings.json` were drawn from a screen of 5,000 distinct
scenarios. The four runtime bands on the original four-worker Mac screen were
under 6 ms, 6 to under 16 ms, 16 to under 200 ms and 200 ms or more. Within
each band the sample picks a random setting from each of 50 equal rank slices.
This intentionally gives expensive cases more weight than their frequency.

Each setting encodes CP, durability, required progress, quality cap, base
progress, base quality, job level, charges, optional action mask, adversarial
mode, full-quality requirement and backloaded progress. The mask bits are
Heart and Soul (1), Quick Innovation (2) and Trained Eye (4).

Every round has four jobs of 50 settings. Each contains 12 or 13 cases per
runtime band. The assignment starts with the slowest band, adding the most
expensive remaining setting to the lightest job with room. Weights are the sum
of prior Mac timings for the three versions. The four totals range from 18.409
to 18.415 seconds. Actual runner speed and browser costs can differ.

A runner measures all three versions back to back for each setting. The
initial order varies across settings. Rotating it each round gives every
version a turn in every slot. Three rounds give 1,800 trials per platform.

## What is timed

Each trial times the first solve and an immediate repeat on the same pool.
The timer runs on a worker from constructing TropicalSolver through the return
from solve. It excludes loading the module, starting threads and independently
replaying the resulting macro. The checker compares capped quality, action
count and duration. It also flags changes in the actual macro or raw outcome.

Chrome starts once per job and primes all three builds on a small case.
Every measured trial navigates to a new document with a fresh module instance,
linear memory and workers. It terminates the workers before the next trial and
disables the back/forward cache. A first solve is fresh at the instance level.
Chrome and its code cache can survive across trials. A repeat is the second
solve, which might still include compilation by V8.

The browser reports linear memory at module load, after thread initialization
and after each solve. It cannot shrink during the trial. The second reading
includes the first solve's high-water mark. On macOS each pair runs in a new
process. Peak RSS covers both solves. The process instruction counters also
include the send and receive overhead around each solve.

## Repeat the native run

Run these commands at the repository root on macOS with a clean output path.

```sh
out=$(mktemp -d)
for name in pre time current; do
    python3 -B solver-bench/prepare.py "$name" "$out/$name"
    (cd "$out/$name" && CARGO_TARGET_DIR="$PWD/target" cargo build -p solver-bench --release --locked --bin solver-bench)
    cp "$out/$name/target/release/solver-bench" "$out/$name.bin"
done
python3 -B solver-bench/native.py "$out" "$out/mac.jsonl"
python3 -B solver-bench/check.py "$out/mac.jsonl"
```

The Chrome workflow builds each version once, runs the twelve jobs in
parallel and combines the observations in the `chrome-comparison` artifact.
