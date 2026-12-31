# Tropical table storage spot check

The current paired run compares `packed` with `selected`, which adds only the
Horizon trim trigger and Contour view reuse. Both controls come from the
[original run](https://github.com/jfarmer/raphael-rs/actions/runs/52988561813).
The 20 settings and T01 each have four rounds with alternating build order.
T15 and S942 each run once per build. The 15-minute cutoff accommodates
S942, which approached the previous eight-minute cutoff.

## Original run

The benchmark builds the dense solver and its packed successor from snapshots on this branch. The comparison uses the same simulator and Tropical solver harness on an Apple silicon macOS runner and in headless Chrome on Linux. The GUI selects the worker count with `ensure_initialized(None)`.

| Build | Change |
| --- | --- |
| dense | Tables before run packing |
| packed | Run packing with 64-bit counts |
| trim | Use the dense footprint for voluntary shortening in Horizon |
| batch | Classify equal demands once per loss case before pricing |
| view | Evaluate the Contour view once per freeze |
| size | Store the completed Contour table's byte count |
| combined | Apply all four changes to packed |

`prepare.py` exports dense, packed and combined directly. Each individual experiment applies the diff of one commit to the packed snapshot. The runner is identical for all builds. The experiments leave the hard memory limit unchanged.

## Schedule

The twenty selected scenarios from `settings.json` include four cases in each of the first three historical runtime bands and eight in the slowest band. Selection favors earlier regressions, high memory usage, adversarial cases and crafts with charges. Treat the sample as a check for regressions. It does not estimate the workload distribution.

| Job | Cases | Measurements |
| --- | --- | --- |
| sample | 20 selected cases | Dense, packed and combined, three rounds |
| lookups | 64484, 64578, 85502 and 97113 | Packed and separate changes to Contour, plus batch on 64578 |
| layers | T01 and four price-heavy cases | Compare trim, combined and both controls on T01. Compare batch with packed on the other four. |
| T15 | Large search that previously fit only with packing in Chrome | One fresh solve each for dense, packed, trim and combined |
| S942 | Earlier memory failure | One fresh solve each for dense, packed and combined |

All versions for a case within a job run on the same machine. The schedule rotates the build order through every slot on repeated cases. The three additional scenarios in `scenarios.py` contain only the numerical solver inputs. They encode CP, durability, required progress, quality cap, base progress, base quality, level, charges, optional action mask, adversarial mode, full-quality requirement and backloaded progress.

## Measurements

Each regular trial runs a first solve and an immediate repeat using one initialized thread pool. Solver creation and search are timed. The runner replays returned macros outside the timer. The checker compares capped quality, action count and duration and lists any tied macros separately.

The browser starts once per job and primes each build. Every trial gets a fresh page, module, memory and workers. A failed page gets one retry with a new browser. A solver reporting OutOfMemory in a long trial is a completed measurement of failure. The browser records linear memory after each solve, so the second reading is a high-water mark for the pair. Native trials record peak process RSS across the pair. Hardware counters on virtual machines may be unavailable.

The `storage-comparison` artifact holds the JSON lines and schedule checks. For the main sample, take the median for each setting, then sum those medians. Compare individual changes only with their own same-job packed control. Keep failed attempts out of timing totals.
