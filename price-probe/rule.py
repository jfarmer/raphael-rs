"""rule.py <folder>: what a condition would do: use the prices of the check only if the bound that the check found for all lengths is below the bound of the first table at its length."""
import ast,collections,glob,json,math,statistics as st,sys
from pathlib import Path
rows=[json.loads(x) for f in glob.glob(sys.argv[1]+"/**/counts-*.jsonl",recursive=True) for x in open(f)]
note=lambda run,w:next((x for x in run["notes"] if x.startswith(w)),None)
T=collections.defaultdict(list)
for r in rows:
    b=r["runs"]["proposed"]; c,e,l=note(b,"check"),note(b,"end"),r["runs"].get("last")
    if not c or "Unknown" not in c or not l or l["same_price"] or not l.get("instructions"): continue
    w=c.split(); level,best,target=float(w[3]),float(w[4]),int(w[5])
    tables=[x for x in b["notes"] if x.startswith("table")]
    first=ast.literal_eval(e[e.index("["):])[0] if e else None
    # The first table is still in the list if its price is zero, but its bound is known only at the last length.
    u=first[1]/64 if first and first[0]==[0,0,0,0] else None
    ratio=l["instructions"]/b["instructions"]
    T[r["group"]].append((ratio,u and 0<best<u,best/target,u and u/target,r["craft"],round(b["instructions"]/1e9,2)))
for g,v in T.items():
    print("==",g)
    for x in sorted(v): print("  %+.0f%%"%(100*(x[0]-1)),"use" if x[1] else "keep" if x[1] is not None else "?",f"check {x[2]:.2f}",f"first {x[3]:.2f}" if x[3] else "",x[5],"G",x[4])
print("\nwith the condition (crafts where it is unknown keep the base):")
base=collections.Counter()
for r in rows: base[r["group"]]+=r["runs"]["proposed"]["instructions"]
for g,v in T.items():
    u=[x for x in v if x[1]]; d=sum(r["runs"]["last"]["instructions"]-r["runs"]["proposed"]["instructions"] for r in rows if r["group"]==g and r["craft"] in {x[4] for x in u})
    print(f"  {g}: used on {len(u)}, {d/1e9:+.1f} G of {base[g]/1e9:.1f} ({100*d/base[g]:+.1f}%), faster by over 2% {sum(x[0]<.98 for x in u)}, slower {sum(x[0]>1.02 for x in u)}")
