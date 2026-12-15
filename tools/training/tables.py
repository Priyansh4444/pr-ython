import csv
import tempfile
import textwrap
from dataclasses import dataclass, field
from pathlib import Path


@dataclass
class Account:
    name: str
    balance: float = 0.0
    entries: list = field(default_factory=list)

    def post(self, amount, memo=""):
        if amount == 0:
            raise ValueError("empty entry")
        self.balance += amount
        self.entries.append((amount, memo))
        return self

    @property
    def count(self):
        return len(self.entries)


ledger = Path(tempfile.mkdtemp()) / "ledger.csv"
out = ledger.open("w", newline="")
writer = csv.writer(out)
writer.writerow(["day", "account", "amount", "memo"])
for i in range(300):
    writer.writerow([f"2024-{i % 12 + 1:02d}-{i % 28 + 1:02d}", f"acct {i % 6}", (i * 7919 % 2000) / 8 - 100, 'says "hi", ok' if i % 9 == 0 else ""])
out.close()
accounts, errors = {}, []
for row in csv.DictReader(ledger.open(newline="")):
    account = accounts.setdefault(row["account"], Account(row["account"]))
    try:
        account.post(float(row["amount"]), row["memo"])
    except (ValueError, KeyError) as error:
        errors.append(str(error))
width = max(len(name) for name in accounts)
print("| " + "account".ljust(width) + " | balance | n |")
print("|" + "-" * (width + 2) + "|--------:|--:|")
for account in sorted(accounts.values(), key=lambda a: a.balance, reverse=True):
    print(f"| {account.name:<{width}} | {account.balance:>7,.1f} | {account.count} |")
print(len(errors), repr(Account("x", 1.5)), Account("a") == Account("a"))
print("%s has %d rows, %.1f%% bad" % ("ledger", 300, 100 * len(errors) / 300), "{:>8}|{!r}".format("x", "y"))
print(textwrap.dedent("""
    one
      two
""").strip().upper().replace("ONE", "1"), ledger.name)
ledger.unlink()
ledger.parent.rmdir()
