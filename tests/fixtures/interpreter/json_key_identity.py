import json

# Reuse the first key before, during and after the transition to hashed lookup.
# A duplicate spelling must update the value without replacing the original key.
for width in (0, 2, 3, 4, 5, 6, 24):
    filler = "".join('"extra%d":%d,' % (i, i) for i in range(width))
    doc = json.loads(r'{"user_id":1,"child":{"user_id":2,' + filler +
                     r'"late_key":3,"nested":{"\u0075ser_id":4,"late_key":5,"user_id":6}}}')
    child = doc["child"]
    nested = child["nested"]
    print(next(iter(doc)) is next(iter(child)) is next(iter(nested)))
    print(list(child)[-2] is list(nested)[1], nested)
