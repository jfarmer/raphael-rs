"""draw.py <crafts.json of length-probe> <mac.jsonl>: adds a group of 40 random crafts from the slowest tenth of the 21,187 normal crafts."""
import json, random, sys

crafts = json.load(open(sys.argv[1]))["crafts"]
times = [json.loads(line) for line in open(sys.argv[2])]
times = [(x["seconds"], x["craft"]) for x in times if x["arm"] == "tropical" and x["round"] == 0]
times.sort(reverse=True)
slowest = sorted(craft for _, craft in times[: len(times) // 10])
drawn = random.Random(20261231).sample(slowest, 40)
crafts += [dict(group="slowest tenth", craft=craft) for craft in drawn]
json.dump(dict(crafts=crafts), open("crafts.json", "w"), indent=0)
