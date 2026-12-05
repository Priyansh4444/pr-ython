d = {}
lst = []
total = 0
for i in range(5000):
    total += i % 13
    if i % 500 == 0:
        d[str(i)] = [i, total]
        lst.append(total)
        print("at", i, total)
    if len(lst) > 3 and lst[-1] > total:
        total += 1
print(len(d), lst, total)
sq = [0] * 3000
for i in range(3000):
    sq[i] = i * i
print(sum(sq), sq[2999])
