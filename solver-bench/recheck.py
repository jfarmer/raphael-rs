"""Replay the selected timing swings with the original WASM binaries."""
import json
import random
import sys
from collections import defaultdict
from pathlib import Path

from chrome import run
from scenarios import CONTROL, cases


def schedule():
    settings = cases()
    rng = random.Random("storage-recheck-20261231")
    blocks = []
    for key in ("1422", "95699", "64174", "119895", "22811", "24011"):
        versions = CONTROL + (("trim", "batch", "view", "size") if key == "24011" else ())
        repeats = 2 if key == "24011" else 5
        for cycle in range(repeats):
            order = rng.sample(versions, len(versions))
            for rotation in range(len(order)):
                index = cycle * len(order) + rotation
                blocks.append((index, key, tuple(order)))
                order.append(order.pop(0))
    rng.shuffle(blocks)
    blocks.sort(key=lambda block: block[0])
    for index, key, order in blocks:
        bucket, craft = settings[key]
        for slot, version in enumerate(order):
            yield dict(id=key, shard="recheck", bucket=bucket, settings=craft, round=index,
                       slot=slot, version=version, solves=2)


def verify(tasks, output):
    rows = [json.loads(line) for line in output.read_text().splitlines()]
    answers = defaultdict(set)
    workers = set()
    initial = defaultdict(set)
    for task, row in zip(tasks, rows, strict=True):
        assert all(row[k] == v for k, v in task.items())
        assert "error" not in row and len(row["results"]) == 2
        initial[task["version"]].add(row["initialBytes"])
        for value in row["results"]:
            assert value["workers"] == row["poolSize"]
            workers.add(value["workers"])
            assert value["answer"][0].isdigit() or value["answer"] == "NoSolution"
            answers[task["id"]].add(tuple(value["answer"].split(",")[:3]))
    assert len(workers) == 1 and all(len(v) == 1 for v in initial.values())
    assert all(len(values) == 1 for values in answers.values())
    print(len(rows), "trials", "workers", workers, "outcomes", dict(answers))


if __name__ == "__main__":
    tasks = list(schedule())
    output = Path("recheck.jsonl")
    run(tasks, Path(sys.argv[1]).resolve(), output)
    verify(tasks, output)
