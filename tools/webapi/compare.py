#!/usr/bin/env python3
"""Compare scenarios.py results from stock WebAPI with those from WebAPI with sqlrender-rs.

Usage: compare.py <stock results.json> <sqlrender-rs results.json>

Every scenario must succeed in both runs and give equal results. For /sqlrender/translate only
success is compared: every statement must translate to every dialect. The texts differ in
formatting, in random temp table prefixes and between SqlRender versions (WebAPI bundles its
own); the translate fixture suites check the text, so here the differences are only counted.
"""

import json
import re
import sys


def norm(sql):
    return re.sub(r"\s+", " ", sql or "").strip()


def walk(a, b, path, out):
    if type(a) is not type(b):
        out.append(f"{path}: {json.dumps(a)[:200]} != {json.dumps(b)[:200]}")
    elif isinstance(a, dict):
        for k in sorted(set(a) | set(b)):
            if k not in a or k not in b:
                out.append(f"{path}/{k}: only in {'stock' if k in a else 'sqlrender-rs'}")
            else:
                walk(a[k], b[k], f"{path}/{k}", out)
    elif isinstance(a, list):
        if len(a) != len(b):
            out.append(f"{path}: {len(a)} items != {len(b)} items")
        for i, (x, y) in enumerate(zip(a, b)):
            walk(x, y, f"{path}[{i}]", out)
    elif a != b:
        out.append(f"{path}: {json.dumps(a)[:200]} != {json.dumps(b)[:200]}")


def main(stock_path, ours_path):
    stock = json.load(open(stock_path))
    ours = json.load(open(ours_path))
    failed = False
    for name in sorted(set(stock) | set(ours)):
        a, b = stock.get(name), ours.get(name)
        problems, notes = [], []
        if isinstance(a, dict) and "error" in a:
            problems.append(f"stock WebAPI failed: {a['error'][:500]}")
        elif isinstance(b, dict) and "error" in b:
            problems.append(f"sqlrender-rs failed: {b['error'][:1500]}")
        elif a is None or b is None:
            problems.append("missing from " + ("stock" if a is None else "sqlrender-rs"))
        elif name == "translate":
            differ = 0
            for key in sorted(set(a) | set(b)):
                x, y = a.get(key), b.get(key)
                if isinstance(y, dict) or y is None:
                    problems.append(f"{key}: sqlrender-rs failed: {y}")
                elif isinstance(x, dict) or x is None:
                    notes.append(f"{key}: stock WebAPI failed: {x}")
                elif norm(x) != norm(y):
                    differ += 1
            notes.append(f"{len(b)} translations, {differ} differ in text from stock WebAPI's")
        else:
            walk(a, b, name, problems)
        status = "FAIL" if problems else "ok"
        print(f"{name}: {status}")
        for line in problems + notes:
            print("  " + line)
        failed |= bool(problems)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    main(*sys.argv[1:])
