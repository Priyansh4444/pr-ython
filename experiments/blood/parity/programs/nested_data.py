data = {"users": [{"name": "ann", "tags": ["x", "y"], "age": 30}, {"name": "bob", "tags": [], "age": 25}], "meta": {"n": 2, "ok": True, "r": None}}
for u in sorted(data["users"], key=lambda u: u["age"]): print(u["name"], len(u["tags"]), u)
data["users"][0]["tags"][0] = {"deep": (1, [2, {3}])}
print(data)
def flat(x, path=""):
    if isinstance(x, dict):
        for k, v in x.items(): flat(v, f"{path}/{k}")
    elif isinstance(x, (list, tuple)):
        for i, v in enumerate(x): flat(v, f"{path}[{i}]")
    else: print(path, "=", x)
flat(data)
