# Comparing the Stock solver in Chrome and on macOS

This benchmark runs MacroSolver. The Stock port is the second parent of
the benchmark merge, with both preview revisions in its history. Only
the benchmark branch is needed to export all three versions. They use
the same simulation rules, release profile and GUI thread initializer.
The runner calls `ensure_initialized(None)` and reports how
many Rayon workers actually run the solve.

| Version | Stock solver | Source |
| --- | --- | --- |
| Local preview | Fork's preview at #417 | `050191e2` |
| Upstream preview | Independent CP values computed together in #418 | `ed99be03` |
| Recurrences | Compact quality table and growing step table | `6b888fb5` |

## Sample and schedule

The 200 settings in `settings.json` were drawn from a screen of 5,000 distinct
scenarios with the first dp-tables Tropical solver. The four runtime bands on
the original four-worker Mac screen were
under 6 ms, 6 to under 16 ms, 16 to under 200 ms and 200 ms or more. Within
each band the sample picks a random setting from each of 50 equal rank slices.
This intentionally gives expensive cases more weight than their frequency.

Each setting encodes CP, durability, required progress, quality cap, base
progress, base quality, job level, charges, optional action mask, adversarial
mode, full-quality requirement and backloaded progress. The mask bits are
Heart and Soul (1), Quick Innovation (2) and Trained Eye (4).

The schedule reuses the same 200 settings as the previous Tropical
comparison. Each of the three rounds has six jobs of 33 or 34 settings,
with eight or nine cases per runtime band. The weights come from a
separate screening pass with upstream Stock on the Mac, using
the app default thread count. Place heavy cases in the
lightest job with room and swap pairs in the same band to narrow the
spread. Each job has about 13.37 seconds of predicted native work for
one preview solve per case. The screening pass is excluded from the
comparison.
Host hardware and WASM performance may vary.

A runner measures all three versions back to back for each setting. The
initial order varies across settings. Rotating it each round gives every
version a turn in every slot. Three rounds give 1,800 trials per platform.

## What is timed

Each trial times the first solve and an immediate repeat on the same pool.
The timer runs on a worker from constructing MacroSolver through the return
from solve. It excludes loading the module, starting threads and independently
replaying the resulting macro. The checker compares capped quality, action
count and duration. It also flags changes in the actual macro or raw outcome.

The worker reports the queue's inserted and processed nodes. The combined
value counter uses each solver's own storage units. Compare measured memory
between versions instead of comparing these counters.

Chrome starts once per job and primes all three builds on a small case.
Every measured trial navigates to a new document with a fresh module instance,
linear memory and workers. It terminates the workers before the next trial and
disables the back/forward cache. A first solve is fresh at the instance level.
Chrome and its code cache can survive across trials. A repeat is the second
solve, which might still include compilation by V8.

If the page stops responding or a trial reports an error, the runner
restarts Chrome, primes all versions and retries that pair once.
The JSON retains failed attempts and a second failure is reported
separately. The checker requires every scheduled trial and flags any
missing pairs or score differences. A crash cannot count as NoSolution.

The browser reports linear memory at module load, after thread initialization
and after each solve. It cannot shrink during the trial. The second reading
includes the first solve's high-water mark. On macOS each pair runs in a new
process. Peak RSS covers both solves. The process instruction counters also
include the send and receive overhead around each solve.

## Repeat the native run

Run these commands at the repository root on macOS with a clean output path.

```sh
out=$(mktemp -d)
for name in local preview port; do
    python3 -B solver-bench/prepare.py "$name" "$out/$name"
    (cd "$out/$name" && CARGO_TARGET_DIR="$PWD/target" cargo build -p solver-bench --release --locked --bin solver-bench)
    cp "$out/$name/target/release/solver-bench" "$out/$name.bin"
done
python3 -B solver-bench/native.py "$out" "$out/mac.jsonl"
python3 -B solver-bench/check.py "$out/mac.jsonl"
```

The Chrome workflow builds each version once, runs the eighteen jobs in
parallel and combines the observations in the `chrome-comparison` artifact.
