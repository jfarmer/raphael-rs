import json
import random
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent
VERSIONS = {"local", "preview", "port"}


def cases():
    rows = json.loads((ROOT / "settings.json").read_text())
    assert len({r["settings"] for r in rows}) == len({r["id"] for r in rows}) == 200
    assert Counter(r["bucket"] for r in rows) == {1: 50, 2: 50, 3: 50, 4: 50}
    for shard in range(6):
        group = [r for r in rows if r["shard"] == shard]
        assert len(group) in (33, 34)
        assert all(sum(r["bucket"] == b for r in group) in (8, 9) for b in range(1, 5))
    for r in rows:
        assert len(r["settings"].split(",")) == 12
        assert set(r["order"]) == VERSIONS and len(r["order"]) == 3
    return rows


def schedule(round_no, shard=None):
    rows = cases()
    random.Random(20261230 + round_no).shuffle(rows)
    for r in rows:
        if shard is not None and r["shard"] != shard:
            continue
        order = r["order"][round_no:] + r["order"][:round_no]
        for slot, version in enumerate(order):
            yield dict(id=r["id"], bucket=r["bucket"], shard=r["shard"], settings=r["settings"],
                       round=round_no, slot=slot, version=version)


def decode(line):
    ns, workers, generated, expanded, cells, answer = line.split()
    return dict(ns=int(ns), workers=int(workers), generated=int(generated), expanded=int(expanded),
                cells=int(cells), answer=answer)
