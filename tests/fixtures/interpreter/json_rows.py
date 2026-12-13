import json

# A hit requires the entire property through the colon. The next value may
# have different whitespace, and the next row may encode the name differently.
rows = json.loads(r'''[
    {"user_id":0, "status":"ok", "data":[{"x":1},{"x":2}]},
    {"user_id": 1, "status":null, "data":[{"x":3},{"y":4}]},
    {"user_id":2, "user_id":3, "\u0075ser_id":4, "status":"changed"},
    {"status":false, "user_id":5},
    {}, {"user_id":6}, {"user_id":7, "other":true}
]''')
print(rows)
keys = [next(iter(row)) for row in rows if "user_id" in row and next(iter(row)) == "user_id"]
print(all(key is keys[0] for key in keys))
print(json.loads(r'[{"a\"b" :1},{"a\"b" :2},{"a\"b":3}]'))

for bad in ('{"name" 2}', '{"name":}', '{"name":2,}', '{"name":2,"x":}', '{"name":'):
    try:
        json.loads('[{"name":"Ω"},\n' + bad + ']')
    except json.JSONDecodeError as error:
        print(error.msg, error.pos, error.lineno, error.colno)
