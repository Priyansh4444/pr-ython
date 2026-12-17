import html
import html as markup
import urllib.parse
import urllib.parse as up
from html import escape, unescape
from urllib import parse
from urllib.parse import parse_qs, parse_qsl, quote, quote_plus, unquote, unquote_plus, urlencode


def attempt(call, *args, **kw):
    try:
        print(ascii(call(*args, **kw)))
    except Exception as error:
        print(type(error).__name__, error)


class Name:
    def __init__(self, name):
        self.name = name

    def __str__(self):
        return f"<{self.name}>"


print(escape("<a href=\"x\">Tom & 'Jerry'</a>"), html.escape("\"'", quote=False), markup.escape("\"'&", False))
for text in [
    "plain", "&amp;&lt;&gt;&quot;&#39;&#x27;&nbsp;", "&AMP &amp &ampx &notit; &notin; &copy2 &nosuch; &", "&;&#;&#x;&#xg;&#",
    "&#0;&#13;&#128;&#x9f;&#129;&#xD800;&#x110000;&#99999999999999999999;&#xfffe;&#1;&#xb;&#127;&#xfdd0;&#65&#x41 b",
    "&NewLine;&Tab;&fjlig;&acE;&CounterClockwiseContourIntegral;&zwnj;&ZeroWidthSpace;", "&ampamp;", "&amp;lt;",
    "&aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa;", "&gté;&é;&gt&gt", "caf&eacute; &frac12;&frac12x &sup1a &thetasym;",
]:
    print(ascii(unescape(text)))
for value in [None, 5, [], ["a"], {"b": 1}]:
    attempt(unescape, value)
    attempt(escape, value)

for text in ["", "a b/c", "é€😀", "~-_.*!'()", "100%", "a+b&c=d", "\n\x00\x7f", b"", b"a b/\xff", None, 3]:
    attempt(quote, text)
    attempt(quote_plus, text)
attempt(quote, "a/b c", safe="")
attempt(quote, "a/b cé", " é/")
attempt(quote, "é", encoding="latin-1")
attempt(quote, b"a", encoding="utf-8")
attempt(quote, b"a", errors="strict")
attempt(quote_plus, "a b+c", safe="+ ")
attempt(quote_plus, b"a b+c", b"+")

for text in [
    "", "plain", "a%20b+c", "%C3%A9%e2%82%ac", "%C3", "%C3%", "%zz%4%%41", "é%C3%A9é", "%C3é%A9", "%ff%41", b"%41+%ff",
    "%EF%BF%BD%ff",
]:
    attempt(unquote, text)
    attempt(unquote, text, errors="ignore")
    attempt(up.unquote_to_bytes, text)
attempt(unquote, "%E9", "latin-1")
attempt(unquote, "a+%41", None, None)
attempt(unquote_plus, "a+b%2Bc")
attempt(unquote_plus, None)
attempt(unquote, None)
attempt(unquote, 7)
attempt(unquote, [1])

for query in ["", "a=1&b=2&a=3", "a=&b&=c&&d==e", "x=%20+%C3%A9&y%3D=1", "a=1;b=2", None]:
    attempt(parse_qs, query)
    attempt(parse_qsl, query, keep_blank_values=True)
    attempt(parse_qsl, query, strict_parsing=True)
attempt(parse_qs, "a=1;b=2&c", separator=";")
attempt(parse_qs, "a=1", separator="")
attempt(parse_qs, "a=1&b=2", max_num_fields=1)
attempt(parse_qsl, "a=1&b=2", max_num_fields=2)

print(urlencode({"a": 1, "b c": "d/e&", "é": None, b"f ": b"\xff", 2.5: True}))
print(urlencode([("k", [1, "x y"]), ("l", ()), ("m", "no")]), urlencode([("k", [1, "x y"]), ("l", ()), ("m", "no")], doseq=True))
print(urlencode({"n": Name("a b"), "r": range(2), "i": 3, "s": "str", "d": {"p": 1, "q": 2}}, True))
print(urlencode({"q": "a b/c"}, quote_via=quote), urlencode({"q": "a b/c"}, quote_via=parse.quote_plus, safe="/"), urlencode({}))
print(urllib.parse.quote("a b"), up.unquote("%41"), parse.urlencode([]))
