class Vec:
    def __init__(self, x, y):
        self.x = x
        self.y = y
    def add(self, other):
        return Vec(self.x + other.x, self.y + other.y)
    def dot(self, other):
        return self.x * other.x + self.y * other.y
class Particle:
    def __init__(self, pos, vel):
        self.pos = pos
        self.vel = vel
        self.age = 0
    def step(self):
        self.pos = self.pos.add(self.vel)
        self.age += 1
        if self.pos.dot(self.pos) > 1000000:
            self.vel = Vec(-self.vel.x, -self.vel.y)
ps = [Particle(Vec(i, -i), Vec(i % 7 - 3, i % 5 - 2)) for i in range(100)]
for _ in range(10000):
    for p in ps:
        p.step()
print(sum(p.pos.x for p in ps), sum(p.pos.y for p in ps), sum(p.age for p in ps))
