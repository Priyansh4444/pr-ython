from datetime import datetime, timedelta, timezone
from zoneinfo import ZoneInfo
import random
rnd = random.Random(3)
names = ["America/Los_Angeles", "Europe/London", "Europe/Dublin", "Asia/Kolkata", "UTC", "Australia/Lord_Howe", "America/Sao_Paulo", "Africa/Casablanca", "Asia/Tokyo", "Pacific/Apia", "Antarctica/Troll", "Etc/GMT+5", "America/Nuuk"]
for n in names:
    z = ZoneInfo(n)
    print(repr(z), z)
    for i in range(25):
        t = rnd.randrange(-3 * 10**9, 5 * 10**9)
        d = datetime.fromtimestamp(t, z)
        print(d, d.fold, d.tzname(), d.utcoffset(), d.timestamp() == t, repr(d.replace(fold=1 - d.fold)), d + timedelta(days=100), d.astimezone(timezone.utc))
        n2 = datetime(rnd.randrange(1880, 2100), rnd.randrange(1, 13), rnd.randrange(1, 29), rnd.randrange(24), rnd.randrange(60), tzinfo=z, fold=rnd.randrange(2))
        print(n2, n2.astimezone(timezone.utc), n2.strftime("%c %Z %z"), n2 - d, n2 < d, n2 == d)
    for y in range(1960, 2050, 25):
        for m in (3, 4, 9, 10, 11):
            base = datetime(y, m, 1, tzinfo=timezone.utc)
            for h in range(0, 31 * 24, 1):
                d = (base + timedelta(hours=h, minutes=30)).astimezone(z)
                if d.fold: print(d, d.tzname())
