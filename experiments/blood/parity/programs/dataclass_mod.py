from dataclasses import dataclass, field
@dataclass
class P:
    x: int
    y: int = 2
    tags: list = field(default_factory=list)
p = P(1); p.tags.append("a")
print(p, p == P(1, 2, ["a"]), P(1).tags, p.x)
@dataclass(frozen=True, order=True)
class Q:
    a: int
print(Q(1) < Q(2), hash(Q(1)) == hash(Q(1)))
