import re, sys

wasm = sys.argv[1] == "wasm"
vector = r"\s(v128\.|i32x4\.|i8x16\.|i16x8\.|i64x2\.)" if wasm else r"\s\w+\s.*%xmm"
packed = r"\si32x4\.(add|max_s|min_s|gt_s|lt_s)" if wasm else r"\s(v?paddd|v?pcmpgtd|v?pmaxsd|v?pminsd)\s"
name, rows, body = None, {}, {}
for path in sys.argv[2:]:
    for line in open(path):
        m = re.match(r"([\w$.]+):", line)
        if m and not m[1].startswith((".L", "$")) and "raphael_solver" in m[1]:
            name = m[1]
            rows[name] = [0, 0, 0]
        elif name and line.startswith("\t") and not line.startswith("\t."):
            body.setdefault(name, []).append(line.strip().replace("\t", " "))
            rows[name][0] += 1
            rows[name][1] += bool(re.search(vector, line))
            rows[name][2] += bool(re.search(packed, line))
total = [0, 0, 0]
for name, r in sorted(rows.items()):
    if "horizon" in name and ("bound" in name or "length_table" in name):
        total = [a + b for a, b in zip(total, r)]
        if r[1]:
            print("FN %d %d %d %s" % (*r, name))
print("SUM all %d vector %d packed %d" % tuple(total))
for name in body:
    if wasm and "bridge_producer_consumer6helper" in name and "i32x4" in name and "horizon" in name and rows[name][1] > 5:
        for i, line in enumerate(body[name]):
            print("BODY %04d %s" % (i, line))
