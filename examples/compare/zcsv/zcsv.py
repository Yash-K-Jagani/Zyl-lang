#!/usr/bin/env python3
"""zcsv — summarize a sales CSV."""

import sys

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(newline="\n")
if hasattr(sys.stderr, "reconfigure"):
    sys.stderr.reconfigure(newline="\n")

HEADER = "region,product,units,revenue"


def fail(message, code):
    print(message, file=sys.stderr)
    return code


def malformed(line):
    print(f"error: malformed row {line}", file=sys.stderr)
    return 1


def main():
    args = sys.argv[1:]
    if len(args) != 1:
        return fail("usage: zcsv <csvfile>", 2)
    try:
        with open(args[0], "r", encoding="utf-8") as handle:
            text = handle.read()
    except OSError:
        return fail("error: cannot read file", 2)

    lines = text.split("\n")
    regions = {}
    region_order = []
    products = {}
    product_order = []
    rows = 0
    units_total = 0
    revenue_total = 0
    header_seen = False
    for index, raw in enumerate(lines):
        line = raw.strip()
        if not line:
            continue
        if not header_seen:
            if line != HEADER:
                return fail("error: invalid header", 1)
            header_seen = True
            continue
        fields = line.split(",")
        if len(fields) != 4:
            return malformed(index + 1)
        try:
            units = int(fields[2])
            revenue = int(fields[3])
        except ValueError:
            return malformed(index + 1)
        rows += 1
        units_total += units
        revenue_total += revenue
        region = fields[0]
        if region not in regions:
            regions[region] = [0, 0, 0]
            region_order.append(region)
        regions[region][0] += 1
        regions[region][1] += units
        regions[region][2] += revenue
        product = fields[1]
        if product not in products:
            products[product] = [0, 0]
            product_order.append(product)
        products[product][0] += units
        products[product][1] += revenue
    if not header_seen:
        return fail("error: invalid header", 1)

    print(f"rows: {rows}")
    print(f"units: {units_total}")
    print(f"revenue: {revenue_total}")
    print("regions:")
    for region in sorted(region_order):
        count, units, revenue = regions[region]
        print(f"  {region} {count} {units} {revenue}")
    print("products:")
    top = sorted(product_order, key=lambda name: (-products[name][1], name))[:3]
    for product in top:
        units, revenue = products[product]
        print(f"  {product} {units} {revenue}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
