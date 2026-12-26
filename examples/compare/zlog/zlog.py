#!/usr/bin/env python3
"""zlog — summarize an access log."""

import sys
from collections import Counter

# Keep stdout/stderr bytes identical on every platform (including Windows,
# where text-mode streams otherwise translate "\n" to "\r\n").
if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(newline="\n")
if hasattr(sys.stderr, "reconfigure"):
    sys.stderr.reconfigure(newline="\n")


def main():
    args = sys.argv[1:]
    if len(args) != 1:
        print("usage: zlog <logfile>", file=sys.stderr)
        return 2
    try:
        with open(args[0], "r", encoding="utf-8") as handle:
            text = handle.read()
    except OSError:
        print("error: cannot read file", file=sys.stderr)
        return 2

    requests = 0
    errors = 0
    total_ms = 0
    methods = Counter()
    paths = Counter()
    for line in text.split("\n"):
        line = line.strip()
        if not line:
            continue
        fields = line.split(" ")
        if len(fields) < 5:
            continue
        try:
            status = int(fields[3])
            latency = int(fields[4])
        except ValueError:
            continue
        requests += 1
        if status >= 400:
            errors += 1
        total_ms += latency
        methods[fields[1]] += 1
        paths[fields[2]] += 1

    print(f"requests: {requests}")
    print(f"errors: {errors}")
    print(f"avg_ms: {total_ms // requests if requests else 0}")
    print("methods:")
    for key in sorted(methods):
        print(f"  {key} {methods[key]}")
    print("paths:")
    top = sorted(paths.items(), key=lambda item: (-item[1], item[0]))[:3]
    for path, count in top:
        print(f"  {count} {path}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
