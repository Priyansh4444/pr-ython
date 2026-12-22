# The alternate form of `g` keeps the decimal point even when no digits follow it.
for spec in ["#.1g", "#.3g", "#g", "#.0g", "#.2G", "#10.1g", "#010.2g", "#.1e", "#.0f", "#.0e", "#.3"]:
    for x in [2.5, -2.5, 1.0, 0.5, 100.0, 1e20, 1e-7, 0.0, 123456.0, 1234567.0]:
        print(spec, x, format(x, spec), f"{x:{spec}}")
for spec in ["#.1g", "#g", "#.3G", "#08.2g", "#.0e"]:
    for x in [2.5, 1.0, 100.0, 0.0, -7.0, 3]:
        print(spec, x, ("%" + spec) % x)
