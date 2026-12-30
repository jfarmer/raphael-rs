"""Require every planned observation and compare the replayed macros."""
import json
import sys
from collections import defaultdict
from pathlib import Path

from scenarios import schedule


def key(task):
    return task["id"], task["version"], task["round"]


def check(path):
    expected = {key(t): t for r in range(3) for t in schedule(r)}
    rows = list(map(json.loads, path.read_text().splitlines()))
    print(f"{len(rows)} of {len(expected)} trials")
    assert len(rows) == len(expected) == 1800
    answers, scores, initial, ready = (defaultdict(set) for _ in range(4))
    workers = defaultdict(set)
    seconds = defaultdict(list)
    jobs = defaultdict(float)
    for row in rows:
        plan = expected.pop(key(row))
        assert all(row[k] == v for k, v in plan.items()), plan
        assert not row.get("error"), (plan, row.get("error"))
        assert len(row["results"]) == 2
        job = row["shard"], row["round"]
        version = row["version"]
        for n, value in enumerate(row["results"]):
            answer = value["answer"]
            fields = answer.split(",")
            assert answer == "NoSolution" or (len(fields) >= 6 and all(f.isdigit() for f in fields[:5])), (plan, answer)
            assert value["workers"] > 0 and value["ns"] > 0
            workers[job].add(value["workers"])
            scores[row["id"]].add(tuple(fields[:3]))
            answers[row["id"]].add(answer)
            seconds[version, n].append(value["ns"] / 1e9)
        if "readyBytes" in row:
            initial[version].add(row["initialBytes"])
            ready[version, row["poolSize"]].add(row["readyBytes"])
            jobs[job] = max(jobs[job], row["elapsed"])
            assert row["initialBytes"] <= row["readyBytes"] <= row["results"][0]["bytes"] <= row["results"][1]["bytes"]
    assert not expected
    assert all(len(values) == 1 for values in workers.values()), workers
    print("Workers per pool", sorted(set.union(*workers.values())))
    for version, sizes in sorted(initial.items()):
        print(version, "initial bytes", sorted(sizes))
        assert len(sizes) == 1
    for group, sizes in sorted(ready.items()):
        print(*group, "bytes after pool setup", min(sizes), "to", max(sizes))
    for phase in (0, 1):
        for version in ("pre", "time", "current"):
            print(version, ["first", "repeat"][phase], round(sum(seconds[version, phase]), 3), "s")
    changed = [k for k, v in scores.items() if len(v) > 1]
    print("Different scores", changed)
    print("Different actions or replay outcomes", [k for k, v in answers.items() if len(v) > 1])
    if jobs:
        print("Job seconds", sorted(round(value, 1) for value in jobs.values()))
    assert not changed
    return rows


if __name__ == "__main__":
    check(Path(sys.argv[1]))
