#!/usr/bin/env python3
"""zcalc — evaluate integer arithmetic expressions."""

import sys

# Keep stdout/stderr bytes identical on every platform (including Windows,
# where text-mode streams otherwise translate "\n" to "\r\n").
if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(newline="\n")
if hasattr(sys.stderr, "reconfigure"):
    sys.stderr.reconfigure(newline="\n")


class Parser:
    def __init__(self, text):
        self.chars = list(text)
        self.pos = 0

    def skip_space(self):
        while self.pos < len(self.chars) and self.chars[self.pos] in " \t":
            self.pos += 1

    def peek(self):
        self.skip_space()
        if self.pos >= len(self.chars):
            return ""
        return self.chars[self.pos]

    def number(self):
        self.skip_space()
        start = self.pos
        value = 0
        while self.pos < len(self.chars) and self.chars[self.pos].isdigit():
            value = value * 10 + (ord(self.chars[self.pos]) - ord("0"))
            self.pos += 1
        if self.pos == start:
            raise ValueError("invalid expression")
        return value

    def factor(self):
        self.skip_space()
        if self.pos < len(self.chars) and self.chars[self.pos] == "-":
            self.pos += 1
            return -self.factor()
        if self.peek() == "(":
            self.pos += 1
            inner = self.expr()
            self.skip_space()
            if self.pos >= len(self.chars) or self.chars[self.pos] != ")":
                raise ValueError("invalid expression")
            self.pos += 1
            return inner
        return self.number()

    def term(self):
        value = self.factor()
        while True:
            op = self.peek()
            if op == "*":
                self.pos += 1
                value *= self.factor()
            elif op == "/" or op == "%":
                self.pos += 1
                rhs = self.factor()
                if rhs == 0:
                    raise ValueError("division by zero")
                if op == "/":
                    value = abs(value) // abs(rhs) * (-1 if (value < 0) != (rhs < 0) else 1)
                else:
                    value = value - (abs(value) // abs(rhs) * (-1 if (value < 0) != (rhs < 0) else 1)) * rhs
            else:
                return value

    def expr(self):
        value = self.term()
        while True:
            op = self.peek()
            if op == "+":
                self.pos += 1
                value += self.term()
            elif op == "-":
                self.pos += 1
                value -= self.term()
            else:
                return value


def evaluate(text):
    parser = Parser(text)
    value = parser.expr()
    parser.skip_space()
    if parser.pos != len(parser.chars):
        raise ValueError("invalid expression")
    return value


def main():
    args = sys.argv[1:]
    if not args:
        print("usage: zcalc <expression>...", file=sys.stderr)
        return 2
    for text in args:
        try:
            print(evaluate(text))
        except ValueError as error:
            print(f"error: {error}", file=sys.stderr)
            return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
