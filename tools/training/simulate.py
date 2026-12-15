import math
import random


class Agent:
    def __init__(self, name, skill, rng):
        self.name = name
        self.skill = skill
        self.rng = rng
        self.wins = 0
        self.history = []

    def act(self, state, depth=0):
        best, choice = -math.inf, None
        for move in legal(state):
            value = self.score(state, move) + self.rng.random() * self.skill
            if value > best:
                best, choice = value, move
        return choice

    def score(self, state, move):
        return sum(w for w in lines(state, move) if w) / (1 + abs(move - 4))


def legal(state):
    return [i for i, cell in enumerate(state) if cell == 0]


def lines(state, move):
    row, col = divmod(move, 3)
    found = [state[row * 3] + state[row * 3 + 1], state[col] + state[col + 3]]
    if row == col:
        found.append(state[0] + state[4])
    return found


def winner(state):
    for a, b, c in ((0, 1, 2), (3, 4, 5), (6, 7, 8), (0, 3, 6), (1, 4, 7), (2, 5, 8), (0, 4, 8), (2, 4, 6)):
        if state[a] and state[a] == state[b] == state[c]:
            return state[a]
    return 0


def play(one, two):
    state = [0] * 9
    players = {1: one, -1: two}
    turn = 1
    while any(cell == 0 for cell in state):
        move = players[turn].act(tuple(state))
        state[move] = turn
        if winner(state):
            players[turn].wins += 1
            break
        turn = -turn
    one.history.append(tuple(state))
    return winner(state)


rng = random.Random(7)
field = [Agent(f"p{i}", 0.5 + i / 4, rng) for i in range(5)]
results = {}
for a in range(len(field)):
    for b in range(len(field)):
        if a != b:
            for _ in range(6):
                results.setdefault((a, b), []).append(play(field[a], field[b]))
for agent in sorted(field, key=lambda p: (-p.wins, p.name)):
    print(f"{agent.name} {agent.wins:3d} {len(set(agent.history))}")
print(sum(len(v) for v in results.values()), max(results, key=lambda k: sum(results[k])))


def monte(n):
    inside = 0
    for _ in range(n):
        x, y = rng.uniform(-1, 1), rng.uniform(-1, 1)
        if x * x + y * y <= 1:
            inside += 1
    return 4 * inside / n


print(round(monte(3000), 3))
