counter = 0
def bump():
    global counter
    counter += 100
for i in range(3000):
    counter += 1
    if i % 1000 == 0:
        bump()
print(counter)
LIMIT = 50
def scaled(x):
    return x * LIMIT + 1
acc = 0
for i in range(3000):
    acc += scaled(i)
print(acc)
