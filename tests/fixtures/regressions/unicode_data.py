import unicodedata as u
print(u.normalize('NFKD', 'Pokédex ﬁ ①').upper(), u.normalize('NFC', 'e\u0301'), u.is_normalized('NFD', 'é'), u.combining('\u0301'), u.combining('a'), u.unidata_version)
try: u.normalize('X', 'a')
except ValueError as e: print(e)
