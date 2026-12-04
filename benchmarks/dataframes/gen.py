import random, sys
random.seed(7)
n = int(sys.argv[2])
regions = ["north", "south", "east", "west", "central"]
with open(sys.argv[1], "w") as f:
    f.write("id,region,ms,bytes,ok\n")
    for i in range(n):
        f.write(f"{i},{random.choice(regions)},{random.random() * 500:.3f},{random.randint(0, 10**6)},{random.random() < 0.9}\n")
