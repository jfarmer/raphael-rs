"""Check the matched schedule and separate resource failures from actual answers."""
from collections import defaultdict
import json
from pathlib import Path
import statistics
import sys

from scenarios import CONTROL, PAIR, SELECTED_SHARDS, SHARDS, schedule


def outcome(answer):
    if answer[0].isdigit():
        return tuple(map(int, answer.split(",")[:3]))
    return answer


def key(row):
    return row["shard"], row["id"], row["round"], row["version"]


def read(directory, platform, shards=SHARDS):
    expected = {key(t): t for shard in shards for t in schedule(shard)}
    trials = []
    errors = []
    for file in sorted(directory.glob(platform + "-*.jsonl")):
        for line in file.read_text().splitlines():
            row = json.loads(line)
            task = expected.pop(key(row))
            assert all(row[k] == v for k, v in task.items()), key(row)
            if "error" in row:
                errors.append((key(row), row["error"]))
                continue
            values = row["results"]
            assert len(values) == task["solves"]
            assert len({v["workers"] for v in values}) == 1 and values[0]["workers"] > 0
            if platform == "web":
                assert values[0]["workers"] == row["poolSize"]
                assert 0 < row["initialBytes"] <= row["readyBytes"] <= values[0]["bytes"] <= values[-1]["bytes"]
            else:
                assert row["peak_rss"] > 0
            trials.append(row)
    if expected:
        errors.append(("missing", list(expected)))
    return trials, errors


def verify(directory, platform, selected=False):
    trials, errors = read(directory, platform, SELECTED_SHARDS if selected else SHARDS)
    answers = defaultdict(set)
    macros = defaultdict(set)
    pools = defaultdict(set)
    initial = defaultdict(set)
    samples = defaultdict(list)
    failures = []
    for row in trials:
        group, case, _, version = key(row)
        pools[group].add(row["results"][0]["workers"])
        if platform == "web":
            initial[(group, version)].add(row["initialBytes"])
        for which, result in enumerate(row["results"]):
            value = outcome(result["answer"])
            if value != "NoSolution" and not isinstance(value, tuple):
                failures.append((case, version, value))
                if case not in {"T15", "S942"} or value != "OutOfMemory":
                    errors.append((key(row), value))
                continue
            answers[case].add(value)
            macros[case].add(result["answer"])
            samples[(group, case, version, which)].append(result["ns"] / 1e6)
    print(platform, "complete trials", len(trials), "workers", dict(pools))
    print(platform, "retries", sum(len(r.get("failures", [])) for r in trials))
    print(platform, "resource limits", failures)
    print(platform, "different macros", sorted(case for case, v in macros.items() if len(v) > 1))
    for group, vals in (("workers", pools), ("initial WASM memory", initial), ("scores", answers)):
        errors.extend((group, k, v) for k, v in vals.items() if len(v) > 1)
    for which, name in enumerate(("first", "repeat")):
        for version in (PAIR if selected else CONTROL):
            times = [statistics.median(v) for (g, _, ver, w), v in samples.items()
                     if g in ("sample", "panel") and ver == version and w == which]
            print(platform, version, name, len(times), "cases", round(sum(times), 3), "ms")
    for item in errors:
        print(platform, "check", item)
    return errors


if __name__ == "__main__":
    folder = Path(sys.argv[1])
    problems = [issue for platform in ("mac", "web")
                for issue in verify(folder, platform, "--selected" in sys.argv)]
    sys.exit(bool(problems))
