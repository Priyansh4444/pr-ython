"""Lists that items leave and enter at the front, mixed with everything else that moves items."""


class Random:
    def __init__(self, seed):
        self.state = seed

    def below(self, limit):
        self.state = (self.state * 1103515245 + 12345) % 2147483648
        return (self.state >> 8) % limit


def step(items, choice, n, random):
    if choice < 5 and items:
        return items.pop(0)
    if choice < 9:
        items.insert(0, n)
    elif choice < 13:
        items.append(n)
    elif choice == 13 and items:
        return items.pop()
    elif choice == 14 and items:
        del items[0]
    elif choice == 15 and items:
        items[random.below(len(items))] = -n
    elif choice == 16:
        items.extend([n, n + 1])
    elif choice == 17 and items:
        return items.pop(random.below(len(items)))
    elif choice == 18:
        items.insert(random.below(len(items) + 1), n)
    elif choice == 19:
        items[:2] = [n]
    elif choice == 20:
        items.reverse()
    elif choice == 21:
        items += (n,)
    elif choice == 22 and items:
        items.remove(items[-1])
    return None


for seed in range(12):
    random = Random(seed)
    items = [str(seed)] * random.below(5)
    taken = []
    for n in range(1500):
        taken.append(step(items, random.below(24), n, random))
    copy = items[:]
    items.sort(key=str)
    print(seed, len(items), hash(tuple(copy[1:9]) if not any(isinstance(i, str) for i in copy[1:9]) else 0), copy[:6], items[:3])
    print(sum(value for value in taken if isinstance(value, int)), items == sorted(copy, key=str), copy[-3:])

queue = [0]
seen = 0
while queue:
    node = queue.pop(0)
    seen += 1
    if node < 4000:
        queue.append(node * 2 + 1)
        queue.append(node * 2 + 2)
print(seen)

front = []
for i in range(5000):
    front.insert(0, i)
print(front[:3], front[-3:], len(front), sum(front))
while len(front) > 3:
    front.pop(0)
    front.pop()
print(front, front * 2, [*front, 1], front + [2])
iterator = iter([1, 2, 3, 4, 5, 6])
shifting = [1, 2, 3, 4, 5, 6]
for value in shifting:
    print(value, end=" ")
    if value % 2:
        shifting.pop(0)
print(shifting)
numbers = list(range(1000))
total = 0
for i in range(800):
    numbers.pop(0)
    numbers[i % 100] += 1
    total += numbers[0] + numbers[-1] + numbers[i % len(numbers)]
print(total, len(numbers), max(numbers))
empty = [1]
empty.pop(0)
try:
    empty.pop(0)
except IndexError as error:
    print(error, empty)
empty.append(2)
print(empty)
