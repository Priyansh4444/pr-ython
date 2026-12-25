"""What cannot be a key or an element, and what else the messages say."""
print
for f in [lambda: "a" % (1, 2), lambda: "a" % 5, lambda: "%s" % (1,2,3), lambda: "a" % [1], lambda: "a" % {}, lambda:"%s%s" % (1,), lambda:"%d" % "x", lambda: "%*d" % (1,2,3), ]:
    try: print(f())
    except Exception as e: print(type(e), e)
l=[]; d={}; s=set(); fs=frozenset(); import collections; dd=collections.defaultdict(int); c=collections.Counter(); od=collections.OrderedDict()
class U:
    __hash__=None
for f in [lambda:d[l], lambda:d.get(l), lambda: l in d, lambda: l in s, lambda: s.add(l), lambda:{l}, lambda:{l:1}, lambda:hash(l), lambda:d.setdefault(l,1), lambda:d.pop(l), lambda:d.pop(l,1), lambda: set([l]), lambda:frozenset([l]), lambda:dict([(l,1)]), lambda:s.remove(l), lambda:s.discard(l), lambda:{x for x in [l]}, lambda:{x:1 for x in [l]}, lambda:dd[l], lambda:c[l], lambda:c.update([l]), lambda:od[l], lambda:s|{(1,l)}, lambda:dict.fromkeys([l]), lambda:s.union([l]), lambda:s.update([l]), lambda:s-{1,(l,)}, lambda:{d}, lambda:{U()}, lambda:d[{}], lambda:d[s], lambda:hash((1,l)), lambda:d[1,l],  lambda:s.intersection([l]), lambda:s.difference([l]), lambda:s.issubset([l]), lambda:collections.Counter([l]), lambda:l in fs, lambda:l in {1,2},lambda:s==5]:
    try: print(f())
    except Exception as e: print(type(e), e)
def asg(): d[l]=1
def dl(): del d[l]
def aug(): d[l]+=1
for f in [asg,dl,aug]:
    try: print(f())
    except Exception as e: print(type(e), e)

l=[1]; s={1,2}; fs=frozenset(s)
import collections
def g(): yield l
class U: __hash__=None
F=[lambda:s.isdisjoint([l]),lambda:s.issuperset([l]),lambda:s.symmetric_difference([l]),lambda:s.symmetric_difference_update([l]),lambda:s.difference_update([l]),lambda:s.intersection_update([l]),lambda:s.intersection(g()),lambda:s.difference({(1,):2},[l]),lambda:s.issubset(g()),lambda:fs.intersection([l]),lambda:fs.union([l]),lambda:s.intersection([1],[(1,l)]),
lambda:collections.Counter(g()),lambda:collections.Counter().update([U()]),lambda:collections.Counter([(1,l)]),lambda:collections.Counter().subtract([l]),lambda:collections.Counter()[l],lambda:collections.Counter([U()]),lambda:set().intersection([l]),lambda:set().difference([l]),lambda:set().issubset([l]),lambda:set().isdisjoint([l]),lambda:set().issuperset([l])]
for f in F:
    try: print(f())
    except Exception as e: print(type(e), e)
