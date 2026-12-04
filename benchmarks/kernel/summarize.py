import csv, collections, statistics, sys
for path in sys.argv[1:]:
    d = collections.defaultdict(list)
    for r in csv.DictReader(open(path)):
        d[r["variant"]].append(int(r["wall_ns"]) / 1000)
    print(path)
    for k, v in sorted(d.items(), key=lambda p: statistics.median(p[1])):
        print(f"{k:<24} n={len(v):3} p50={statistics.median(v):9.2f} us p95={sorted(v)[int(len(v)*.95)]:9.2f} us min={min(v):9.2f} us")
