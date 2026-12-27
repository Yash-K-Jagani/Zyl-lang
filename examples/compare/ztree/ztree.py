#!/usr/bin/env python3
"""ztree — print a sorted recursive directory inventory."""

import os
import sys

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(newline="\n")
if hasattr(sys.stderr, "reconfigure"):
    sys.stderr.reconfigure(newline="\n")


def fail(message, code):
    print(message, file=sys.stderr)
    return code


def trim_trailing_slashes(path):
    end = len(path)
    while end > 1 and path[end - 1] in ("/", "\\"):
        end -= 1
    return path[:end]


def walk(dir_path, depth, stats):
    try:
        names = os.listdir(dir_path)
    except OSError:
        fail("error: cannot read directory", 2)
        sys.exit(2)
    names.sort()
    for name in names:
        full = os.path.join(dir_path, name)
        if os.path.isdir(full):
            print(" " * (depth * 2) + name + "/")
            stats["dirs"] += 1
            walk(full, depth + 1, stats)
        else:
            try:
                with open(full, "rb") as handle:
                    data = handle.read()
            except OSError:
                fail("error: cannot read file", 2)
                sys.exit(2)
            print(" " * (depth * 2) + f"{name} {len(data)}")
            stats["files"] += 1
            stats["bytes"] += len(data)


def main():
    args = sys.argv[1:]
    if len(args) != 1:
        return fail("usage: ztree <dir>", 2)
    root = trim_trailing_slashes(args[0])
    if not os.path.isdir(root):
        return fail("error: not a directory", 2)
    print("/" if root == "/" else root + "/")
    stats = {"files": 0, "dirs": 0, "bytes": 0}
    walk(root, 1, stats)
    print(f"files: {stats['files']}")
    print(f"dirs: {stats['dirs']}")
    print(f"bytes: {stats['bytes']}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
