"""candidates.py: writes crafts.json with the 250 sampled crafts (sample.json, seed 20261230, drawn by price-probe/draw.py on
bench/cap-check-prices) and the candidates for the two groups with the most work in the passes.

`most work` gets the 300 normal crafts with the most expanded labels in the saved Mac run. `most work, other modes` gets the
80 adversarial and charges crafts with the most generated labels in the other saved run, and 776,65,12000,32300 adversarial,
which the notes of 2026-12-26 measured. select_crafts.py keeps those with the most labels taken back from waiting."""
import json, re
from pathlib import Path

HERE = Path(__file__).resolve().parent
SESSIONS = Path("/Users/jesse/github/raphael-rs/sessions")
sample = json.loads((HERE / "sample.json").read_text())
sample.pop("more")
crafts = [dict(group=g, craft=c) for g, v in sample.items() for c in v]


def rows(path, keep):
    return [r for r in map(json.loads, open(SESSIONS / path)) if keep(r)]


saved = rows("2026-12-30-stock-419/data/mac.jsonl", lambda r: r["arm"] == "tropical" and r["round"] == 0)
labels = lambda r: int(re.search(r"expanded_labels: (\d+)", r["stats"])[1]) if r["stats"] else 0
top = [r["craft"] for r in sorted(saved, key=labels, reverse=True)[:300]]
other = rows("2026-12-30-all-recipes-dp-tables/data/mac.jsonl", lambda r: r["arm"] == "new" and r["list"] != "normal")
most = [r["craft"] for r in sorted(other, key=lambda r: -(r["labels"] or 0))[:80]]
named = "776,65,12000,32300,324,344,100,0,3,1,0,0"
candidates = {"most work": top, "most work, other modes": [named] + [c for c in most if c != named]}
(HERE / "crafts.json").write_text(json.dumps(dict(crafts=crafts, candidates=candidates), indent=0) + "\n")
print({k: len(v) for k, v in candidates.items()}, len(crafts))
for r in sorted(other, key=lambda r: -(r["labels"] or 0))[:12]:
    print(r["list"], r["craft"], r["answer"], r["seconds"], r["labels"], r["peak"])
