def run(n):
    total = 0
    i = 0
    while i < n:
        if i % 3 == 0:
            total += i & 1023
        elif i % 5 == 0:
            total -= i >> 3
        else:
            total ^= i
        i += 1
    return total
print(run(4000000))
