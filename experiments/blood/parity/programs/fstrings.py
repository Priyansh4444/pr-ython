x, y, name = 42, 3.14159, "Bob"
print(f"{x} {y:.2f} {name!r} {name:>6}|{name:<6}|{name:^7}|{x:05d}|{x:+}|{x:x}|{x:#x}|{x:b}|{x:o}|{x:,}|{1234567:,}|{1234567.891:,.2f}")
print(f"{y:8.3f}|{y:<8.3f}|{y:e}|{y:.3e}|{y:g}|{1e10:g}|{0.00001:g}|{y:.0f}|{0.5:.0%}|{0.123:.1%}|{x:e}|{x:.1f}")
print(f"{x=} {x = } {y=:.1f} {name=}", f"{{}} {x}{{", f"{'a' + 'b'}", f"{x!s:>5}", f"{[1, 2]}", f"{ {'a': 1}['a'] }")
w = 10
print(f"{name:>{w}}|{y:{w}.{2}f}|{'x':*^{w}}|{-5:=+6}|{-5:06}|{5: }|{True}|{None}|{True:d}")
print("%d %s %5.2f %r %x %05d %-5s| %% %c" % (1, "a", 2.5, "q", 255, 42, "ab", "z"), "%s" % 5, "%s" % (1,), "%(a)s %(b)d" % {"a": 1, "b": 2})
print("{} {} {}".format(1, "b", 2.5), "{0}{1}{0}".format("a", "b"), "{a:>4}|{b:.1f}".format(a=1, b=2.25), "{:>5}|{:<5}|{:^5}".format("a", "b", "c"), "{0[1]} {1}".format([1, 2], 3) if False else "")
print(f"{1e20:.0f} {1e20} {123456789:.3g} {2.5:.0f} {3.5:.0f} {1e-10:.3f} {-0.0:.1f}")
print(f"{12345678:_} {255:08b} {255:#010x} {'abcdef':.3} {'ab':5.1}| {3:c}" if False else f"{12345678:_} {255:08b} {255:#010x} {'abcdef':.3} {'ab':5.1}|")
print(format(3.14159, ".3f"), format(42, "b"), format("a", ">3"), format(5), f"{x:{'>'}{6}}")
print(f'{"nested " + f"{x + 1}"}', f"{(lambda q: q * 2)(4)}", f"{x if x > 1 else 0}")
print(f"{float('inf')} {float('nan'):.2f} {float('-inf'):8} {1000000.0:,} {1e6:n}" if False else f"{float('inf')} {float('nan'):.2f} {float('-inf'):8}| {1000000.0:,}")
