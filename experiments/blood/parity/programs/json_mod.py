import json
print(json.dumps({"a": [1, 2.5, None, True], "b": "x\n\u00e9"}), json.dumps([1, 2], indent=2), json.loads('{"k": [1, 2, {"z": null}], "f": 1.5e3}'))
print(json.dumps({"b": 1, "a": 2}, sort_keys=True), json.loads("[]"), json.dumps("é", ensure_ascii=False))
try: json.loads("{bad")
except json.JSONDecodeError as e: print(e)
