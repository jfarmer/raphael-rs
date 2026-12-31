"""Matched spot checks drawn from the published screen and three memory stress cases."""
import json
import random
from pathlib import Path

ROOT = Path(__file__).resolve().parent
MAIN = (
    (49, 111228, 95699, 120178),
    (1422, 9849, 49831, 64174),
    (119895, 22811, 93260, 24011),
    (97113, 113675, 85502, 126927, 64578, 64484, 85447, 121337),
)
HISTORY = {
    "T01": "791,70,9700,17300,325,337,100,1,2,1,0,0",
    "T15": "757,70,9700,17300,269,304,100,1,3,1,0,0",
    "S942": "942,95,13820,13775,296,192,100,1,0,1,0,0",
}
SHARDS = ("sample", "lookups", "layers", "T15", "S942")
SELECTED_SHARDS = ("panel", "T01", "T15-pair", "S942-pair")
CONTROL = ("dense", "packed", "combined")
PAIR = ("packed", "selected")


def cases():
    rows = json.loads((ROOT / "settings.json").read_text())
    selected = {n: b for b, ids in enumerate(MAIN, 1) for n in ids}
    main = {}
    for r in rows:
        key = r["id"]
        if key in selected:
            assert r["bucket"] == selected[key]
            main[str(key)] = (r["bucket"], r["settings"])
    assert len(main) == len(selected) == 20
    main.update({key: (0, settings) for key, settings in HISTORY.items()})
    assert len(set(main.values())) == 23
    return main


def trials(shard):
    if shard == "sample":
        for band in MAIN:
            for key in band:
                yield str(key), CONTROL, 3, 2
    elif shard == "lookups":
        yield "64484", ("packed", "view", "size"), 3, 2
        yield "64578", ("packed", "view", "size", "batch"), 4, 2
        for key in ("85502", "97113"):
            yield key, ("packed", "view", "size"), 3, 2
    elif shard == "layers":
        yield "T01", ("packed", "trim", "combined", "dense"), 4, 2
        for key in ("126927", "93260", "113675", "121337"):
            yield key, ("packed", "batch"), 6, 2
    elif shard == "T15":
        yield shard, ("packed", "trim", "combined", "dense"), 1, 1
    elif shard == "S942":
        yield shard, CONTROL, 1, 1
    elif shard == "panel":
        for band in MAIN:
            for key in band:
                yield str(key), PAIR, 4, 2
    elif shard == "T01":
        yield shard, PAIR, 4, 2
    elif shard in ("T15-pair", "S942-pair"):
        yield shard.removesuffix("-pair"), PAIR, 1, 1
    else:
        raise ValueError(shard)


def schedule(shard):
    settings = cases()
    rng = random.Random("storage-20261231-" + shard)
    groups = []
    for key, versions, rounds, solves in trials(shard):
        order = rng.sample(versions, len(versions))
        for index in range(rounds):
            groups.append((index, key, tuple(order), solves))
            order.append(order.pop(0))
    rng.shuffle(groups)
    groups.sort(key=lambda group: group[0])
    for index, key, order, solves in groups:
        bucket, craft = settings[key]
        for slot, version in enumerate(order):
            yield dict(id=key, shard=shard, bucket=bucket, settings=craft, round=index,
                       slot=slot, version=version, solves=solves)


def decode(line):
    ns, workers, generated, expanded, cells, answer = line.split()
    return dict(ns=int(ns), workers=int(workers), generated=int(generated), expanded=int(expanded),
                cells=int(cells), answer=answer)
