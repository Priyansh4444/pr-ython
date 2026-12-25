import json
d = json.JSONDecoder()
t = 'é {"a": [1, 2.5, "x"]} tail'
print(d.raw_decode(t, 2), d.raw_decode(t[2:]), d.raw_decode(s='12 ', idx=1))
print(d.decode(' [1] '))
for f in (lambda: d.raw_decode(' 1'), lambda: d.decode('1 2'), lambda: d.raw_decode('{"a" 1}', idx=0)):
    try: f()
    except json.JSONDecodeError as e: print(e, e.pos)
