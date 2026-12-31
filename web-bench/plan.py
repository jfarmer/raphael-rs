"""plan.py <machine> <rounds> <output>: writes the job lists of one machine for `failures.py`, in random order."""
import json, random, sys

FAILED = """788,60,5600,10800,310,297,100,2,2,0,0,0 720,60,7480,13620,307,323,100,0,0,0,0,0 620,60,12300,2500,261,266,100,0,0,0,0,0
687,60,5940,7800,246,242,100,3,1,0,0,0 649,70,9700,17300,331,338,100,1,0,1,0,0 664,50,6700,14200,316,300,100,2,3,0,0,0
358,35,5679,5755,300,211,90,3,1,0,0,0 760,70,9700,17300,295,320,100,1,3,1,0,0 776,50,9000,23000,324,336,100,1,0,0,0,0
446,25,7128,960,222,224,100,2,3,0,0,0 776,55,7600,21100,309,297,100,2,0,1,0,0 604,55,7600,21100,262,261,100,2,0,1,0,0
791,45,6900,22100,316,306,100,4,3,0,0,0 664,70,9700,17300,332,340,100,1,1,1,0,0 649,70,10040,21200,309,299,100,0,3,0,0,0
745,60,5940,7800,280,282,100,3,0,1,0,0 431,35,8000,22000,232,254,100,1,0,1,0,0 757,60,5600,10800,257,269,100,2,2,0,0,0
634,65,12000,32300,202,225,100,0,3,0,0,0 692,40,3000,11000,330,387,100,0,0,0,0,0 773,80,9900,20300,324,334,100,0,3,0,0,0
791,45,6900,22100,310,298,100,4,3,0,0,0 760,35,7500,21000,295,320,100,1,3,1,0,0 617,40,4448,11505,138,276,100,1,0,0,0,0
788,35,8000,22000,325,335,100,1,2,0,0,0 687,50,6700,14200,246,242,100,2,3,1,0,0 791,50,9000,23000,325,337,100,1,3,0,0,0
446,60,5940,7800,222,224,100,3,3,1,0,0 687,55,7600,21100,246,242,100,2,3,0,0,0 745,45,6900,22100,280,282,100,4,0,0,0,0""".split()
find = lambda start: next(craft for craft in FAILED if craft.startswith(start))
BIG = [find("687,50,"), find("791,50,"), find("788,35,")]
SHORT = find("776,50,")


def page(*crafts, threads=4, limit=120, wait=0):
    return dict(crafts=crafts, threads=threads, limit=limit, wait=wait)


def run(name, jobs, way="navigate", flags=()):
    return dict(name=name, flags=flags, way=way, jobs=jobs)


def plan():
    many = [page(SHORT)] * 12
    fourth = [page(craft) for craft in BIG]
    return [run("fresh", [page(craft)]) for craft in FAILED] + [
        run("fourth-634", [*fourth, page(find("634,65,"))]),
        run("fourth-634-reload", [*fourth, page(find("634,65,"))], way="reload"),
        run("fourth-776", [*fourth, page(SHORT)]),
        run("many", many),
        run("many-reload", many, way="reload"),
        run("many-reload-slow", [page(SHORT, wait=20)] * 6, way="reload"),
        run("many-no-bfcache", many, flags=["--disable-features=BackForwardCache"]),
        run("many-no-sandbox", many, flags=["--no-sandbox"]),
        run("website", [page(*BIG, SHORT, find("760,35,"), find("649,70,9700"), find("776,55,"), find("687,50,"), threads=2)]),
    ]


machine, rounds, output = sys.argv[1:]
runs = [x for _ in range(int(rounds)) for x in plan()]
random.Random(int(machine)).shuffle(runs)
json.dump(runs, open(output, "w"))
