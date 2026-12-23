# %% log_report
import re, json
from collections import Counter, defaultdict
levels, slow = Counter(), defaultdict(list)
for line in open("log.txt"):
    date, level, user, ms = line.split(" ", 3)
    levels[level] += 1
    if level == "ERROR":
        slow[user.split("=")[1]].append(int(ms.split("=")[1]))
print(json.dumps({"levels": levels, "slow": {k: max(v) for k, v in sorted(slow.items())}}, indent=2)[:200])
# %% tokenizer_and_parser
import re
TOKEN = re.compile(r"\s*(?:(\d+)|(.))")
def tokens(text):
    for number, operator in TOKEN.findall(text):
        yield int(number) if number else operator
class Parser:
    def __init__(self, text):
        self.tokens = list(tokens(text)) + [None]
        self.at = 0
    def take(self):
        self.at += 1
        return self.tokens[self.at - 1]
    def expression(self):
        value = self.term()
        while self.tokens[self.at] in ("+", "-"):
            value = value + self.term() if self.take() == "+" else value - self.term()
        return value
    def term(self):
        value = self.factor()
        while self.tokens[self.at] == "*":
            self.take()
            value *= self.factor()
        return value
    def factor(self):
        token = self.take()
        if token == "(":
            token = self.expression()
            self.take()
        return token
print(sum(Parser("1 + 2 * (3 + 4) - 5 * (6 - 7) + " + str(i)).expression() for i in range(5_000)))
# %% n_queens
def solve(n, row=0, columns=0, left=0, right=0):
    if row == n:
        return 1
    count = 0
    free = ~(columns | left | right) & ((1 << n) - 1)
    while free:
        bit = free & -free
        free ^= bit
        count += solve(n, row + 1, columns | bit, (left | bit) << 1, (right | bit) >> 1)
    return count
print(solve(8))
# %% nbody
import math
bodies = [[0.0, 0.0, 0.0, 0.0, 10.0], [1.0, 0.0, 0.0, 3.0, 0.1], [0.0, 2.0, -2.0, 0.0, 0.1]]
for _ in range(8_000):
    for i, a in enumerate(bodies):
        for b in bodies[i + 1 :]:
            dx, dy = a[0] - b[0], a[1] - b[1]
            force = 0.001 / math.sqrt(dx * dx + dy * dy + 0.01) ** 3
            a[2] -= dx * b[4] * force
            a[3] -= dy * b[4] * force
            b[2] += dx * a[4] * force
            b[3] += dy * a[4] * force
    for body in bodies:
        body[0] += body[2] * 0.001
        body[1] += body[3] * 0.001
print([round(value, 6) for value in bodies[1]])
# %% edit_distance
def distance(a, b):
    row = list(range(len(b) + 1))
    for i, x in enumerate(a, 1):
        last, row[0] = row[0], i
        for j, y in enumerate(b, 1):
            last, row[j] = row[j], min(row[j] + 1, row[j - 1] + 1, last + (x != y))
    return row[-1]
print(distance("kitten sitting" * 30, "sitting kitten" * 30))
# %% life
cells = {(x, y) for x in range(40) for y in range(40) if (x * y + x) % 3 == 0}
for _ in range(15):
    near = {}
    for x, y in cells:
        for dx in (-1, 0, 1):
            for dy in (-1, 0, 1):
                if dx or dy:
                    near[x + dx, y + dy] = near.get((x + dx, y + dy), 0) + 1
    cells = {cell for cell, count in near.items() if count == 3 or count == 2 and cell in cells}
print(len(cells))
# %% markdown_table
rows = [(f"name {i}", i * 3, i / 7) for i in range(20_000)]
widths = [max(len(str(value)) for value in column) for column in zip(*rows)]
lines = ["| " + " | ".join(str(v).ljust(w) for v, w in zip(row, widths)) + " |" for row in rows]
print(len("\n".join(lines)), lines[7])
# %% dependency_order
from collections import defaultdict
edges = defaultdict(set)
for i in range(1, 6_000):
    edges[i].update({i // 2, i // 3})
order, state = [], {}
def visit(node):
    if state.get(node):
        return
    state[node] = 1
    for other in sorted(edges[node]):
        visit(other)
    order.append(node)
for node in range(6_000):
    visit(node)
print(len(order), order[:8])
