# textwrap: what is built in and what runs from CPython's source, together.
import textwrap
from textwrap import TextWrapper, dedent, shorten

text = "The quick brown fox, jumping over the (very) lazy dog-like animal; e.g. a well-known --long-option and\ttabs.  Two spaces. averyveryverylongwordthatdoesnotfit été — dash"
for width in (10, 20, 40, 70):
    print(textwrap.wrap(text, width))
    print(textwrap.fill(text, width, initial_indent="* ", subsequent_indent="  ", max_lines=3, placeholder=" [...]"))
    print(TextWrapper(width=width, break_long_words=False, break_on_hyphens=False, fix_sentence_endings=True).wrap(text))
    print(shorten(text, width))
print(dedent("  a\n    b\n"), textwrap.indent("x\ny\n", "> "), end="")
print(textwrap.wrap(""), textwrap.fill("a b", 1), textwrap.wrap("a\n\nb   c", drop_whitespace=False, replace_whitespace=False, width=3))
for bad in (dict(width=0), dict(width=5, max_lines=1, placeholder="too long")):
    try:
        textwrap.wrap("some text", **bad)
    except ValueError as error:
        print(error)
