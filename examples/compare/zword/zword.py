#!/usr/bin/env python3
"""zword — count words in a text file and print the top five."""

import sys

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(newline="\n")
if hasattr(sys.stderr, "reconfigure"):
    sys.stderr.reconfigure(newline="\n")


def fail(message, code):
    print(message, file=sys.stderr)
    return code


def is_word_char(c):
    return ("a" <= c <= "z") or ("A" <= c <= "Z") or ("0" <= c <= "9")


def lower_ascii(c):
    if "A" <= c <= "Z":
        return chr(ord(c) + 32)
    return c


def main():
    args = sys.argv[1:]
    if len(args) != 1:
        return fail("usage: zword <textfile>", 2)
    try:
        with open(args[0], "r", encoding="utf-8") as handle:
            text = handle.read()
    except (OSError, UnicodeDecodeError):
        return fail("error: cannot read file", 2)

    counts = {}
    seen = []
    total = 0
    token = []
    for c in text:
        if is_word_char(c):
            token.append(lower_ascii(c))
        elif token:
            word = "".join(token)
            total += 1
            if word not in counts:
                counts[word] = 0
                seen.append(word)
            counts[word] += 1
            token = []
    if token:
        word = "".join(token)
        total += 1
        if word not in counts:
            counts[word] = 0
            seen.append(word)
        counts[word] += 1

    entries = [(word, counts[word]) for word in seen]
    entries.sort(key=lambda item: (-item[1], item[0]))
    print(f"words: {total}")
    print(f"unique: {len(entries)}")
    print("top:")
    for word, count in entries[:5]:
        print(f"  {word} {count}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
