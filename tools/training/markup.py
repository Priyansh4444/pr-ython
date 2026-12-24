"""Scans marked-up text by position, as hand-written parsers and tokenizers do."""

import re

NAME = re.compile(r"[a-zA-Z][-\w]*")
ATTRIBUTE = re.compile(r"\s*(\w+)\s*=\s*('[^']*'|\"[^\"]*\"|[^\s>]+)")
NUMBER = re.compile(r"\d+(\.\d+)?")


class Scanner:
    def __init__(self, text):
        self.text = text
        self.line = 1
        self.tags = []
        self.words = 0

    def advance(self, start, end):
        lines = self.text.count("\n", start, end)
        if lines:
            self.line += lines
        return end

    def attributes(self, place, end):
        found = {}
        while place < end:
            match = ATTRIBUTE.match(self.text, place)
            if not match:
                break
            name, value = match.group(1, 2)
            found[name.lower()] = value.strip("'\"")
            place = match.end()
        return found

    def scan(self):
        text = self.text
        startswith = text.startswith
        place = 0
        while place < len(text):
            opened = text.find("<", place)
            if opened < 0:
                opened = len(text)
            self.words += len(text[place:opened].split())
            place = self.advance(place, opened)
            if place == len(text):
                break
            closed = text.find(">", place) + 1
            if startswith("<!--", place):
                closed = text.index("-->", place) + 3
            elif startswith("</", place):
                self.tags.append((text[place + 2 : closed - 1], None, self.line))
            else:
                name = NAME.match(text, place + 1)
                self.tags.append((name.group(), self.attributes(name.end(), closed), self.line))
            place = self.advance(place, closed)
        return self


def tokens(source):
    place = 0
    while place < len(source):
        char = source[place]
        if char.isspace():
            place += 1
        elif match := NUMBER.match(source, place) or NAME.match(source, place):
            yield match.group()
            place = match.end()
        else:
            yield char
            place += 1


page = "".join(
    f"<li id='{n}' class=\"row\">item {n}\n<a href=/p/{n}>open</a></li><!-- {n} -->\n" for n in range(150)
)
for text in [page, page.replace("open", "öffnen")]:
    scanner = Scanner(text).scan()
    print(scanner.line, scanner.words, len(scanner.tags), scanner.tags[-3:])
print(sum(map(len, tokens("total = rate * (hours + 1.5) - fee_2\n" * 60))))
