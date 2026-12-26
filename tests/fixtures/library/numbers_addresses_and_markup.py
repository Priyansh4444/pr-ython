# Modules that run from CPython's own source: fractions, ipaddress, graphlib and
# colorsys, and `platform` and `html.parser`, which are built in.
import builtins
import colorsys
import copy
import ipaddress
import math
import platform
import statistics
from fractions import Fraction
from graphlib import CycleError, TopologicalSorter
from html.parser import HTMLParser
from numbers import Integral, Number, Rational, Real

half, third = Fraction(1, 2), Fraction("1/3")
print(half + third, half - third, half * third, half / third, half**2, half**-3, 4**half, half // third, half % third)
print(half + 1, 1 - third, 2.5 * half, half < third, half == 0.5, third != 1 / 3, max(half, third, 0.4), abs(-third), +half, -half)
print(Fraction(3.25), Fraction("-1.25e2"), Fraction(7, -21), Fraction(math.pi).limit_denominator(1000), Fraction(half))
print(round(Fraction(17, 6)), round(Fraction(17, 6), 2), math.floor(-half), math.ceil(-half), math.trunc(Fraction(-7, 2)), int(Fraction(9, 2)))
print(float(third), bool(Fraction(0)), str(third), repr(third), f"{third:.3f} {third:>10} {Fraction(22, 7):.2e}", divmod(Fraction(7, 2), third))
print(sum(Fraction(1, n) for n in range(1, 30)), {half: "a", third: "b"}[Fraction(2, 4)], len({half, Fraction(3, 6), third}), hash(half) == hash(0.5))
print(sorted([half, third, Fraction(5, 7), Fraction(-1, 9)]), copy.deepcopy(half) is half, half.as_integer_ratio(), half.is_integer())
print([isinstance(value, kind) for value in (1, True, 1.5, half, "1") for kind in (Number, Real, Rational, Integral)])
for wrong in (lambda: Fraction(1, 0), lambda: Fraction("1/x"), lambda: half + "1", lambda: Fraction(1.5, 2), lambda: half < "a", lambda: Fraction([1])):
    try:
        print(wrong())
    except (ArithmeticError, TypeError, ValueError) as error:
        print(type(error).__name__, error)

network = ipaddress.ip_network("192.168.4.0/22")
print(network, network.netmask, network.hostmask, network.prefixlen, network.num_addresses, network[5], network[-1])
print([str(part) for part in network.subnets(prefixlen_diff=1)], network.supernet(), network.overlaps(ipaddress.ip_network("192.168.6.0/24")))
print(ipaddress.ip_address("192.168.5.77") in network, ipaddress.ip_address("192.168.8.1") in network, network.is_private)
print([str(host) for host in ipaddress.ip_network("10.1.0.0/30").hosts()], list(ipaddress.ip_network("10.0.0.0/29").address_exclude(ipaddress.ip_network("10.0.0.0/31"))))
interface = ipaddress.ip_interface("10.2.3.4/16")
print(interface, interface.network, interface.ip, repr(interface), interface.with_netmask)
six = ipaddress.ip_address("fe80::1:2%eth0")
print(six, six.scope_id, six.is_link_local, ipaddress.ip_address("::ffff:1.2.3.4").ipv4_mapped, int(ipaddress.ip_address("::1:0")))
print(ipaddress.ip_address("2001:db8::ff00:42:8329").exploded, ipaddress.ip_network("2001:db8::/126").num_addresses, ipaddress.IPv6Address(1).compressed)
addresses = [ipaddress.ip_address(text) for text in ("10.0.0.10", "9.255.0.1", "10.0.0.9")]
print(sorted(addresses), addresses[0] - 1, addresses[1] < addresses[2], {address: str(address) for address in addresses}[addresses[1]])
print(addresses[0].packed, addresses[0].reverse_pointer, f"{addresses[0]:b}", f"{addresses[0]:#x}", addresses[0].is_multicast)
print(list(ipaddress.collapse_addresses(ipaddress.ip_network(f"10.0.{n}.0/24") for n in range(4))))
for text in ("1.2.3", "1.2.3.256", "01.2.3.4", "::1::", "hello"):
    try:
        print(ipaddress.ip_address(text))
    except ValueError as error:
        print(error)


class Outline(HTMLParser):
    def __init__(self, **options):
        super().__init__(**options)
        self.depth, self.events = 0, []

    def handle_starttag(self, tag, attrs):
        self.events.append(("  " * self.depth + tag, dict(attrs), self.getpos()))
        self.depth += tag not in ("br", "img")

    def handle_endtag(self, tag):
        self.depth -= 1
        self.events.append(("  " * self.depth + "/" + tag, self.get_starttag_text()))

    def handle_data(self, data):
        if data.strip():
            self.events.append(data.strip())

    def handle_entityref(self, name):
        self.events.append(("entity", name))

    def handle_charref(self, name):
        self.events.append(("character", name))

    def handle_comment(self, data):
        self.events.append(("comment", data))

    def handle_decl(self, decl):
        self.events.append(("declaration", decl))

    def handle_pi(self, data):
        self.events.append(("instruction", data))


page = """<!DOCTYPE html>
<html lang=en><head><title>A &amp; B</title><style>p > a { color: red }</style></head>
<body><p class="x y" hidden data-n='1'>One &lt; two&nbsp;&#8212;&#x41; <a href="/?a=1&amp;b=2">link</A></p>
<!-- note --><br/><img src=a.png alt="é &quot;q&quot;"><?php echo 1 ?><p>unclosed <b>bold</p>
<script>if (a < b && "</p>") { run(); }</script></body></html> tail & more"""
for options in ({}, {"convert_charrefs": False}):
    outline = Outline(**options)
    for start in range(0, len(page), 37):
        outline.feed(page[start : start + 37])
    outline.close()
    print(*outline.events, sep="\n")

order = TopologicalSorter({"shirt": ["tie", "belt"], "tie": ["jacket"], "trousers": ["shoes", "belt"], "belt": ["jacket"]})
order.prepare()
while order.is_active():
    ready = order.get_ready()
    print(sorted(ready))
    order.done(*ready)
print([*TopologicalSorter({3: [2], 2: [1]}).static_order()])
try:
    TopologicalSorter({1: [2], 2: [3], 3: [1]}).prepare()
except CycleError as error:
    print(error)

print([tuple(round(part, 4) for part in convert(0.2, 0.4, 0.6)) for convert in (colorsys.rgb_to_hsv, colorsys.hsv_to_rgb, colorsys.rgb_to_hls, colorsys.hls_to_rgb, colorsys.rgb_to_yiq, colorsys.yiq_to_rgb)])
print(platform.system(), platform.machine(), platform.release(), platform.node(), platform.python_version(), platform.python_implementation())
print(statistics.mean([1, 2]), builtins.max(1, 2), builtins.isinstance(1, builtins.int))
