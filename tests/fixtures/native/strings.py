# Indexed ASCII strings compare by character, with negative indices.
s = "the quick brown fox jumps over the lazy dog " * 60
t = s[::-1]
same = vowels = 0
for i in range(len(s)):
    if s[i] == t[-1 - i]:
        same += 1
    if s[i] == "a" or s[i] == "e" or "i" == s[i] or s[i] == "o" or s[i] == "u":
        vowels += 1
    if "a" <= s[i] <= "m" and s[i] != " ":
        vowels += 2
print(same, vowels)


def count_runs(text):
    runs = 0
    for i in range(1, len(text)):
        if text[i] != text[i - 1]:
            runs += 1
    return runs


print(count_runs("aaabbbcccd" * 300), count_runs("ab" * 1500))

# Non-ASCII strings stay with the interpreter.
u = "naïve café " * 200
hits = 0
for i in range(len(u)):
    if u[i] == "é" or u[i] == "a":
        hits += 1
print(hits)

# A string rebound inside the loop.
word = "abc" * 400
n = 0
for i in range(1500):
    if word[i % len(word)] == "c":
        n += 1
    if i % 500 == 499:
        word = word + "zz"
print(n, len(word))

try:
    w = "x" * 1100
    for i in range(1200):
        n += w[i] == "x"
except IndexError as e:
    print("read", e, n)
