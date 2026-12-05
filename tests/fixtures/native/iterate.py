# for-loops over lists compile from the first iteration once hot.
data = [i * 0.25 for i in range(5000)]
total = 0.0
for x in data:
    total += x * x
print(total)

nums = list(range(4000))
evens = odd = 0
for v in nums:
    if v % 2 == 0:
        evens += v
        continue
    odd += 1
    if v > 3500:
        break
else:
    odd = -1
print(evens, odd, v)

# The loop reads the length each time, so appends extend it.
grow = [1] * 1500
seen = 0
for g in grow:
    seen += g
    if len(grow) < 2500:
        grow.append(2)
print(seen, len(grow))

# Rebinding the name does not change what the loop iterates.
src = [3] * 2000
count = 0
for s in src:
    count += s
    if count == 3000:
        src = [100] * 10
print(count, len(src))


# Nested loops over a list inside a compiled range loop, in a function.
def weighted(weights, rounds):
    acc = 0
    for r in range(rounds):
        for w in weights:
            if w > r:
                acc += w - r
            else:
                acc -= 1
        if r % 100 == 99:
            weights = weights + [r]
    return acc


print(weighted([5, 9, 2, 7, 11, 4], 1200))

flags = [True, False] * 1500
on = 0
for flag in flags:
    if flag:
        on += 1
print(on)
for item in []:
    print("never")
else:
    print("empty else")
