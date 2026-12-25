"""summarize.py <binary> < addresses: counts samples by the solver line at each address, and by function."""
import collections, re, subprocess, sys
samples = collections.Counter(line.split()[0] for line in sys.stdin if line.strip())
base = 0
out = subprocess.run(["addr2line", "-aifCe", sys.argv[1]], input="\n".join(samples), capture_output=True, text=True).stdout
frames, address = {}, None
lines = out.split("\n")
i = 0
while i < len(lines) - 1:
    if lines[i].startswith("0x"):
        address = lines[i]
        frames[int(address, 16)] = []
        i += 1
    else:
        frames[int(address, 16)].append((lines[i], lines[i + 1]))
        i += 2
by_line, by_function = collections.Counter(), collections.Counter()
total = sum(samples.values())
for address, n in samples.items():
    stack = frames.get(int(address, 16), [])
    ours = [(f, l) for f, l in stack if "raphael-" in l]
    if ours:
        f, l = ours[0]
        by_line[re.sub(r".*/raphael-", "raphael-", l).split(" ")[0]] += n
        by_function[re.sub(r"::h[0-9a-f]{16}|<.*?>", "", ours[-1][0])] += n
    else:
        name = stack[0] if stack else ("?", "?")
        by_line["other " + name[0][:80]] += n
        by_function["other " + (stack[-1][0] if stack else "?")[:80]] += n
for l, n in by_line.most_common(45):
    print("LINE %.2f%% %s" % (100 * n / total, l))
for f, n in by_function.most_common(20):
    print("FUNCTION %.2f%% %s" % (100 * n / total, f[:140]))
