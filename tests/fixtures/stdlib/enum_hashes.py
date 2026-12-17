"""Hashes and identities of enum members."""

from enum import Enum, IntEnum, StrEnum, Flag, IntFlag
class C(IntEnum):
    A = 5
    B = 10**20
class D(StrEnum):
    X = "abc"
class P(Enum):
    Q = 1
    R = 1
class F(Flag):
    A = 1
    B = 2
class G(IntFlag):
    A = 1
    B = 2
class V(float, Enum):
    H = 2.5
print(hash(C.A), hash(C.B) == hash(10**20), hash(D.X) == hash("abc"), hash(P.Q) == hash("Q"), hash(P.R) == hash("Q"))
print(hash(F.A) == hash("A"), hash(F.A | F.B) == hash("A|B"), hash(F(0)) == hash(None), hash(G.A | G.B), hash(G(0)))
print(hash(V.H) == hash(2.5), hash((P.Q, C.A)) == hash(("Q", 5)), hash(frozenset([P.Q])) == hash(frozenset(["Q"])))
print(id(P.Q) == id(P.R), id(P.Q) == id(P(1)), id(P) == id(type(P.Q)))
print({P.Q: 1}.get("Q"), {C.A: 1}.get(5))
