#!/usr/bin/env python3
"""zmd — render a small Markdown subset to HTML."""

import sys

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(newline="\n")
if hasattr(sys.stderr, "reconfigure"):
    sys.stderr.reconfigure(newline="\n")


def fail(message, code):
    print(message, file=sys.stderr)
    return code


def escape(text):
    return text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")


def inline(text):
    out = []
    i = 0
    while i < len(text):
        c = text[i]
        if c == "*" and i + 1 < len(text) and text[i + 1] == "*":
            close = text.find("**", i + 2)
            if close != -1:
                out.append("<strong>")
                out.append(escape(text[i + 2 : close]))
                out.append("</strong>")
                i = close + 2
            else:
                out.append(escape(c))
                i += 1
        elif c == "*":
            close = text.find("*", i + 1)
            if close != -1:
                out.append("<em>")
                out.append(escape(text[i + 1 : close]))
                out.append("</em>")
                i = close + 1
            else:
                out.append(escape(c))
                i += 1
        elif c == "`":
            close = text.find("`", i + 1)
            if close != -1:
                out.append("<code>")
                out.append(escape(text[i + 1 : close]))
                out.append("</code>")
                i = close + 1
            else:
                out.append(escape(c))
                i += 1
        elif c == "[":
            close_text = text.find("]", i + 1)
            if close_text != -1 and close_text + 1 < len(text) and text[close_text + 1] == "(":
                close_url = text.find(")", close_text + 2)
                if close_url != -1:
                    out.append('<a href="')
                    out.append(escape(text[close_text + 2 : close_url]))
                    out.append('">')
                    out.append(escape(text[i + 1 : close_text]))
                    out.append("</a>")
                    i = close_url + 1
                else:
                    out.append(escape(c))
                    i += 1
            else:
                out.append(escape(c))
                i += 1
        else:
            out.append(escape(c))
            i += 1
    return "".join(out)


def heading_level(line):
    level = 0
    while level < 3 and level < len(line) and line[level] == "#":
        level += 1
    if level > 0 and level < len(line) and line[level] == " ":
        return level
    return 0


def is_bullet(line):
    return line.startswith("- ")


def ordered_marker(line):
    digits = 0
    while digits < len(line) and "0" <= line[digits] <= "9":
        digits += 1
    if digits > 0 and digits + 1 < len(line) and line[digits] == "." and line[digits + 1] == " ":
        return digits + 2
    return 0


def is_block_start(line):
    return heading_level(line) > 0 or is_bullet(line) or ordered_marker(line) > 0


def convert(text):
    lines = text.split("\n")
    out = []
    i = 0
    while i < len(lines):
        line = lines[i].strip()
        if not line:
            i += 1
        elif heading_level(line) > 0:
            level = heading_level(line)
            tag = f"h{level}"
            out.append(f"<{tag}>{inline(line[level + 1:])}</{tag}>\n")
            i += 1
        elif is_bullet(line):
            out.append("<ul>\n")
            while i < len(lines):
                item = lines[i].strip()
                if not item or not is_bullet(item):
                    break
                out.append(f"<li>{inline(item[2:])}</li>\n")
                i += 1
            out.append("</ul>\n")
        elif ordered_marker(line) > 0:
            out.append("<ol>\n")
            while i < len(lines):
                item = lines[i].strip()
                if not item:
                    break
                marker = ordered_marker(item)
                if marker == 0:
                    break
                out.append(f"<li>{inline(item[marker:])}</li>\n")
                i += 1
            out.append("</ol>\n")
        else:
            para = []
            while i < len(lines):
                part = lines[i].strip()
                if not part or is_block_start(part):
                    break
                para.append(part)
                i += 1
            out.append(f"<p>{inline(' '.join(para))}</p>\n")
    return "".join(out)


def main():
    args = sys.argv[1:]
    if len(args) != 1:
        return fail("usage: zmd <file>", 2)
    try:
        with open(args[0], "r", encoding="utf-8") as handle:
            text = handle.read()
    except OSError:
        return fail("error: cannot read file", 2)
    sys.stdout.write(convert(text))
    return 0


if __name__ == "__main__":
    sys.exit(main())
