class InsufficientFunds(Exception):
    def __init__(self, need, have):
        super().__init__(f"need {need}, have {have}")
        self.need, self.have = need, have
class Account:
    interest = 0.02
    def __init__(self, owner, balance=0): self.owner = owner; self._b = balance; self.log = []
    @property
    def balance(self): return self._b
    @balance.setter
    def balance(self, v):
        if v < 0: raise ValueError("negative")
        self._b = v
    def withdraw(self, n):
        if n > self._b: raise InsufficientFunds(n, self._b)
        self._b -= n; self.log.append(("w", n)); return self
    def deposit(self, n): self._b += n; self.log.append(("d", n)); return self
a = Account("ann", 100).deposit(50).withdraw(30)
print(a.balance, a.log, a.balance * Account.interest)
try: a.withdraw(1000)
except InsufficientFunds as e: print(e, e.need - e.have)
try: a.balance = -1
except ValueError as e: print(e)
a.balance = 7; print(a.balance, Account.interest, a.interest)
