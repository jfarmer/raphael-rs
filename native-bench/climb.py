"""climb.py <new|old> <recipe index> <seconds> <output>

Climbs from crafter to crafter on one fixed recipe, towards crafts that stock solves and Tropical does not.
Every crafter is level 100, and every solve is adversarial. Both solvers may use 60 seconds and 4 GiB.

A solver's share is the larger of its two parts of that allowance. Tropical fails when its share reaches 1. As
long as Tropical's share is below stock's, the climb raises the ratio of the two. Once Tropical is behind, the
climb raises Tropical's share and only accepts crafts on which it stays behind. So if it reaches a share of 1
for Tropical, stock is still below 1.

The search is a (1+1) evolution strategy with the 1/5 success rule. It starts again from the best of eight
random crafters when its steps have become too small to change the craft.
"""
import json, math, random, re, struct, subprocess, sys, time
from pathlib import Path

HERE = Path(__file__).resolve().parent
DATA = HERE.parent / "raphael-data/data"
LIMIT_SECONDS, LIMIT_BYTES = 60, 4 << 30

# Gear alone, without food, potion or the specialist's bonus. Lowest: the best level 80 set (its CP is that of
# the first level 80 set). Highest: Gillionaire Girls' melded item level 750 set, 5811 / 5309 / 649, plus what
# the item level 780 tool has more than the item level 750 tool.
LOW, HIGH = (2630, 2470, 421), (5933, 5394, 657)
SPECIALIST = (20, 20, 15)

# (progress, quality, durability, progress_div, quality_div, progress_mod, quality_mod, required craftsmanship):
# for each durability, the level 100 recipe with the largest progress times quality. The last two are known: in
# adversarial mode an old version of Tropical ran out of memory on them where stock did not.
RECIPES = [
    (4700, 14900, 20, 180, 180, 100, 100, 0), (5000, 18500, 25, 170, 150, 90, 75, 0),
    (7300, 18900, 30, 180, 180, 100, 100, 0), (8000, 22000, 35, 180, 180, 100, 100, 0),
    (8900, 23000, 40, 180, 180, 100, 100, 0), (6900, 22100, 45, 170, 150, 90, 75, 0),
    (9800, 27900, 50, 180, 180, 100, 100, 0), (10200, 27900, 55, 180, 180, 100, 100, 0),
    (11250, 31520, 60, 180, 180, 100, 100, 5620), (12000, 32300, 65, 180, 180, 100, 100, 0),
    (12500, 33500, 70, 180, 180, 100, 100, 0), (7800, 19600, 75, 170, 150, 90, 75, 0),
    (9000, 23000, 80, 180, 180, 100, 100, 0), (8448, 8160, 25, 170, 150, 90, 75, 0),
    (2310, 8400, 20, 170, 150, 90, 75, 0),
]


def consumables(name):
    """The bonuses of the level 100 items as (relative, most) for each stat, and the case without an item."""
    found = {((0, 0),) * 3}
    for line in open(DATA / name):
        x = {k: int(v) for k, v in re.findall(r"(\w+): (\d+)", line)}
        if x.get("item_level", 0) >= 640:
            found.add(tuple((x[s + "_rel"], x[s + "_max"]) for s in ("craft", "control", "cp")))
    return sorted(found)


MEALS, POTIONS = consumables("meals.rs"), consumables("potions.rs")
f32 = lambda x: struct.unpack("f", struct.pack("f", x))[0]


def craft(recipe, crafter):
    """The craft as `get_game_settings` of raphael-data computes it, or None if the recipe is not allowed."""
    gear, meal, potion, specialist = crafter
    progress, quality, durability, progress_div, quality_div, progress_mod, quality_mod, required = recipe
    base = [x + specialist * s for x, s in zip(gear, SPECIALIST)]
    total = [x + sum(min(most, x * rel // 100) for rel, most in (MEALS[meal][i], POTIONS[potion][i])) for i, x in enumerate(base)]
    if total[0] < required:
        return None
    bp = f32(f32(f32(f32(total[0] * 10) / progress_div) + 2) * progress_mod) / 100
    bq = f32(f32(f32(f32(total[1] * 10) / quality_div) + 35) * quality_mod) / 100
    return f"{total[2]},{durability},{progress},{quality},{int(f32(bp))},{int(f32(bq))},100,0,{3 * specialist},1,0,0"


def solve(program, argument, solver, share=1.0):
    """Solves within `share` of the allowance. Short solves are repeated, and the smallest numbers count."""
    best = None
    for _ in range(3):
        limits = [str(share * LIMIT_SECONDS), str(math.ceil(share * LIMIT_BYTES))]
        done = subprocess.run([HERE / program, argument, solver, *limits], capture_output=True, text=True, timeout=90)
        if done.returncode:
            return dict(end="crashed: " + done.stderr[-300:], seconds=0, bytes=0)
        x = json.loads(done.stdout)
        if best is None:
            best = x
        elif x["end"] == "finished":
            best["seconds"], best["bytes"] = min(best["seconds"], x["seconds"]), min(best["bytes"], x["bytes"])
        if x["end"] != "finished" or x["seconds"] > 1:
            break
    return best


def used(x):
    return max(x["seconds"] / LIMIT_SECONDS, x["bytes"] / LIMIT_BYTES)


def main(program, index, seconds, output):
    recipe, draw = RECIPES[index], random.Random(index)
    end, seen, out = time.time() + seconds, {}, open(output, "w")

    def measure(crafter, climb, best):
        """(ratio, share of Tropical), with the ratio counted as 1 at most: greater is closer to a loss.

        `best` is the measure to beat. Stock stops as soon as it has used so much that this craft cannot beat it.
        """
        argument = craft(recipe, crafter)
        if argument is None or argument in seen and seen[argument] <= best:
            return (0, 0)
        tropical = solve(program, argument, "tropical")
        failed = tropical["end"] != "finished"
        share = 1.0 if failed else used(tropical)
        limit = min(1.0, share / best[0]) if best[0] else 1.0
        stock = solve("new", argument, "stock", limit)
        ratio = share / used(stock) if stock["end"] == "finished" else 0
        lost = failed and stock["end"] == "finished"
        row = dict(program=program, recipe=recipe, craft=argument, gear=crafter[0], meal=MEALS[crafter[1]], potion=POTIONS[crafter[2]],
                   specialist=crafter[3], climb=climb, tropical=tropical, stock=stock, stock_limit=limit, ratio=ratio, lost=lost)
        out.write(json.dumps(row) + "\n")
        out.flush()
        print(climb, argument, f"tropical {tropical['end']} {tropical['seconds']:.2f} s, stock {stock['end']} {stock['seconds']:.2f} s, ratio {ratio:.2f}",
              "LOST" if lost else "", flush=True)
        seen[argument] = (min(1.0, ratio), share)
        return seen[argument]

    def start():
        gear = tuple(draw.randint(a, b) for a, b in zip(LOW, HIGH))
        return gear, draw.randrange(len(MEALS)), draw.randrange(len(POTIONS)), draw.random() < 0.5

    def step(crafter, size):
        gear, meal, potion, specialist = crafter
        gear = tuple(min(b, max(a, round(x + draw.gauss(0, size) * (b - a)))) for x, a, b in zip(gear, LOW, HIGH))
        if draw.random() < 0.25:
            meal = draw.randrange(len(MEALS))
        if draw.random() < 0.25:
            potion = draw.randrange(len(POTIONS))
        return gear, meal, potion, specialist != (draw.random() < 0.125)

    climb = 0
    while time.time() < end:
        climb += 1
        best, crafter = (0, 0), None
        for candidate in [start() for _ in range(8)]:
            if time.time() < end:
                new = measure(candidate, climb, best)
                if new > best:
                    best, crafter = new, candidate
        size = 0.2
        while (0, 0) < best < (1, 1) and size > 0.003 and time.time() < end:
            candidate = step(crafter, size)
            new = measure(candidate, climb, best)
            if new > best:
                best, crafter, size = new, candidate, size * 1.5
            else:
                size *= 1.5 ** -0.25


if __name__ == "__main__":
    main(sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), sys.argv[4])
