"""draw.py: writes sample.json with 50 random crafts of each of five types, and 1,000 more normal crafts to look for group 6 in. Seed 20261230. The time of a craft plays no part.

The types are those of bench-reads/scenarios.py on bench/stock-quality-reads. `full` and `below` have no Heart and Soul
and no Quick Innovation, `charges` can have both, and `specialist` and `adversarial` can have any result."""
import collections, json, random
from pathlib import Path

HERE = Path(__file__).resolve().parent
SESSIONS = Path("/Users/jesse/github/raphael-rs/sessions")
pool = collections.defaultdict(set)
for line in open(SESSIONS / "2026-12-30-stock-419/data/mac.jsonl"):
    r = json.loads(line)
    x = r["craft"].split(",")
    if r["arm"] != "tropical" or r["round"] != 0 or x[7] != "0":
        continue
    reaches = r["answer"].split(",")[0] == x[3]
    pool["specialist" if int(x[8]) & 3 else "full" if reaches else "below"].add(r["craft"])
    pool["more"].add(r["craft"])
for craft in open(SESSIONS / "2026-12-30-all-recipes-dp-tables/charges.txt").read().split():
    x = craft.split(",")
    if x[7] != "0" and x[9] == "0" and int(x[0]) <= 800 and int(x[1]) <= 80:
        pool["charges"].add(craft)
for line in open(SESSIONS / "2026-12-28-stock-415/data/web-adversarial.jsonl"):
    craft = json.loads(line)["craft"]
    if craft.endswith(",1"):
        pool["adversarial"].add(craft + ",0,0")
rng, sample = random.Random(20261230), {}
for name in ["full", "specialist", "below", "charges", "adversarial"]:
    sample[name] = rng.sample(sorted(pool[name]), 50)
    pool["more"] -= set(sample[name])
    print(name, "drawn from", len(pool[name]))
sample["more"] = rng.sample(sorted(pool["more"]), 1000)
(HERE / "sample.json").write_text(json.dumps(sample, indent=0) + "\n")
