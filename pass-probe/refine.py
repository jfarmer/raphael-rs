import json,sys,random,statistics as st
P="cut_new prune_new compare c_back c_last c_new c_newwait merge rank select copy free history take_best".split()
C="waiting eligible after_last kept new new_eligible new_pruned new_kept expanded expanded_waiting".split()
rows=[json.loads(l) for p in sys.argv[1:] for l in open(p)]
G={}
for r in rows:
    cs=r["runs"]["count"][0]["takes"]
    def one(run):
        f=c_=0; un=ut=0
        for a,b in zip(run["takes"],cs):
            assert a[:2]==b[:2]
            t=dict(zip(P,a[2])); c=dict(zip(C,b[3])); width=1<<a[0]
            # expanded never exceeds the width
            assert c["expanded"]<=width
            u=c["kept"]-c["expanded_waiting"]; low=min(u,max(0,c["kept"]-width))
            un+=u; ut+=low
            cpu=t["c_back"]+t["c_last"]+t["c_new"]+t["c_newwait"]
            w=lambda k:t["compare"]*t[k]/cpu if cpu else 0
            both=c["kept"]+c["new_kept"]
            move=sum(t[k] for k in["merge","rank","select","copy","free"])*(low/both if both else 0)+w("c_back")*(low/c["waiting"] if c["waiting"] else 0)
            comp=(w("c_last")+w("c_newwait"))*(low/c["waiting"] if c["waiting"] else 0)
            f+=move+comp; c_+=move
        return f/1e9,c_/1e9,un,ut
    for mode in["time","keep","one"]:
        v=[one(x) for x in r["runs"][mode]]
        G.setdefault(r["group"],{}).setdefault(mode,[]).append((st.mean(x["seconds"] for x in r["runs"][mode]),st.mean(x[0] for x in v),st.mean(x[1] for x in v),v[0][2],v[0][3]))
rng=random.Random(1)
for g,m in G.items():
    print(g)
    for mode,v in m.items():
        s=sum(x[0] for x in v)
        sh=lambda w,i:100*sum(x[i] for x in w)/sum(x[0] for x in w)
        bs=sorted(sh(rng.choices(v,k=len(v)),1) for _ in range(2000))
        print(f"  {mode}: {s:.2f} s; with comparisons {sum(x[1] for x in v):.3f} s {sh(v,1):.2f}% [{bs[50]:.2f}, {bs[1949]:.2f}] mean {st.mean(100*x[1]/x[0] for x in v):.2f}%; without {sum(x[2] for x in v):.3f} s {sh(v,2):.2f}% mean {st.mean(100*x[2]/x[0] for x in v):.2f}%; unchanged {sum(x[3] for x in v)/1e6:.2f} M, below the width {sum(x[4] for x in v)/1e6:.2f} M")
