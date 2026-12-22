m=0
for i in range(1,30000):
    n=i;c=0
    while n!=1: n=n//2 if n%2==0 else 3*n+1; c+=1
    if c>m: m=c
print(m)
