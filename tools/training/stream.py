from dataclasses import dataclass
from functools import wraps


class Money:
    __slots__ = ("cents", "currency")

    def __init__(self, cents, currency="EUR"):
        self.cents, self.currency = cents, currency

    def __add__(self, other):
        return Money(self.cents + other.cents, self.currency)

    def __lt__(self, other):
        return self.cents < other.cents

    def __eq__(self, other):
        return isinstance(other, Money) and self.cents == other.cents

    def __hash__(self):
        return hash((self.cents, self.currency))

    def __str__(self):
        return f"{self.cents // 100}.{self.cents % 100:02d} {self.currency}"


@dataclass
class Order:
    number: int
    price: Money
    status: str = "open"

    @property
    def late(self):
        return self.status == "open" and self.number % 5 == 0


class Handler:
    def __init__(self, name):
        self.name = name
        self.handled = 0

    def handle(self, event, *rest, **options):
        self.handled += 1
        return getattr(self, "on_" + event[0], self.ignore)(event)

    def ignore(self, event):
        return None


class Shop(Handler):
    def __init__(self, name):
        super().__init__(name)
        self.orders = {}

    def on_order(self, event):
        match event:
            case ("order", int(number), {"cents": cents}):
                self.orders[number] = Order(number, Money(cents))
                return self.orders[number]
            case ("order", number, None):
                raise KeyError(number)
        return None

    def on_paid(self, event):
        order = self.orders[event[1]]
        order.status = "paid"
        return order


def counted(function):
    @wraps(function)
    def wrapper(*args, **kwargs):
        wrapper.calls += 1
        return function(*args, **kwargs)

    wrapper.calls = 0
    return wrapper


def events(n):
    for i in range(n):
        yield "order", i, {"cents": i * 37 % 1000} if i % 50 else None
        if i % 3 == 0:
            yield "paid", i
        elif i % 7 == 0:
            yield "lost", i


def numbered(source):
    for at, event in enumerate(source):
        if event[0] != "lost":
            yield at, event


def chain(*sources):
    for source in sources:
        yield from source


@counted
def dispatch(shop, event, strict=False):
    try:
        return shop.handle(event, strict=strict)
    except KeyError:
        return None


shop = Shop("corner")
results = [dispatch(shop, event) for _, event in numbered(chain(events(300), events(200)))]
total = Money(0)
for order in shop.orders.values():
    if not order.late:
        total = total + order.price
print(total, dispatch.calls, shop.handled, sum(1 for result in results if result))
print(min(order.price for order in shop.orders.values()), len({order.price for order in shop.orders.values()}))
pending = events(20)
print(next(pending), next(pending), sum(len(event) for event in pending))
