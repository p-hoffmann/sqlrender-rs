#!/usr/bin/env python3
"""Compare the HADES test results of stock SqlRender with those of SqlRenderRs.

Usage: compare.py <results directory> [allow-list]

<results directory> holds <package>/<variant>/<run>.json as written by run_tests.R, variant
being stock or ours. Every test that passes with stock SqlRender must pass with SqlRenderRs:
a test that fails (or is missing) only with SqlRenderRs fails the comparison, unless the
allow-list names it. Tests failing with both are listed, not counted against SqlRenderRs.
Prints a summary per package and run, and exits 1 if there is a regression.

<package>/ours/<run>.translate-errors.jsonl, when present, holds the translations that failed
(written by the SqlRender shim): a regression whose messages contain such an error, e.g.
"parse error in statement N", is followed by the statement it failed on.
"""
import json
import sys
from pathlib import Path


def load_allow_list(path):
    allowed = {}
    if path is None:
        return allowed
    for number, line in enumerate(Path(path).read_text().splitlines(), 1):
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        parts = [p.strip() for p in line.split("|")]
        if len(parts) != 4 or not all(parts):
            sys.exit(f"{path}:{number}: expected 'package | run | test id | reason'")
        allowed[tuple(parts[:3])] = parts[3]
    return allowed


def load_run(path):
    if not path.exists():
        return None
    data = json.loads(path.read_text(errors="replace"))
    return {t["id"]: t for t in data["tests"]}


def load_translate_errors(path):
    if not path.exists():
        return []
    records = []
    for line in path.read_text(errors="replace").splitlines():
        line = line.strip()
        if line:
            try:
                records.append(json.loads(line))
            except json.JSONDecodeError:
                pass
    return records


def failed_statements(test, translate_errors, limit=4000):
    """The statements of `translate_errors` whose error message is one of the test's."""
    text = "\n".join(test.get("messages") or []) if test else ""
    shown, out = set(), []
    for record in translate_errors:
        message = (record.get("message") or "").strip()
        sql = record.get("statement") or record.get("sql")
        if not message or not sql or message not in text or (message, sql) in shown:
            continue
        shown.add((message, sql))
        if len(sql) > limit:
            sql = sql[:limit] + f"\n... ({len(sql) - limit} more characters)"
        what = "statement" if record.get("statement") else "input"
        out.append(f"      the {what} that failed to translate:\n        " + sql.strip().replace("\n", "\n        "))
    return out


def messages(test, limit=3000):
    text = "\n".join(test.get("messages") or []) if test else "(no result: the run did not record this test)"
    text = text.strip() or "(no message)"
    if len(text) > limit:
        text = text[:limit] + f"\n... ({len(text) - limit} more characters)"
    return "      " + text.replace("\n", "\n      ")


def main():
    if len(sys.argv) not in (2, 3):
        sys.exit(__doc__)
    root = Path(sys.argv[1])
    allowed = load_allow_list(sys.argv[2] if len(sys.argv) == 3 else None)
    used = set()
    regressions = 0
    packages = sorted(p.name for p in root.iterdir() if p.is_dir())
    if not packages:
        sys.exit(f"no results in {root}")
    summary = []
    for package in packages:
        runs = sorted({p.stem for v in ("stock", "ours") for p in (root / package / v).glob("*.json")})
        if not runs:
            print(f"{package}: no results")
            regressions += 1
            continue
        for run in runs:
            stock = load_run(root / package / "stock" / f"{run}.json")
            ours = load_run(root / package / "ours" / f"{run}.json")
            translate_errors = load_translate_errors(root / package / "ours" / f"{run}.translate-errors.jsonl")
            label = f"{package} ({run})"
            if stock is None or ours is None:
                print(f"\n{label}: no {'stock' if stock is None else 'SqlRenderRs'} results")
                regressions += 1
                continue

            def counts(tests):
                return {s: sum(1 for t in tests.values() if t["status"] == s) for s in ("passed", "failed", "skipped")}

            cs, co = counts(stock), counts(ours)
            summary.append(
                f"{label:40} stock {cs['passed']:4} passed {cs['failed']:3} failed {cs['skipped']:3} skipped"
                f" | SqlRenderRs {co['passed']:4} passed {co['failed']:3} failed {co['skipped']:3} skipped"
            )
            new_failures, both, fixed = [], [], []
            for test_id, s in stock.items():
                o = ours.get(test_id)
                o_status = o["status"] if o else "missing"
                if s["status"] == "passed" and o_status != "passed":
                    new_failures.append((test_id, o))
                elif s["status"] == "failed" and o_status == "failed":
                    both.append(test_id)
                elif s["status"] == "failed" and o_status == "passed":
                    fixed.append(test_id)
            only_ours = [i for i in ours if i not in stock]
            if not (new_failures or both or fixed or only_ours):
                continue
            print(f"\n== {label}")
            for test_id, o in new_failures:
                key = (package, run, test_id)
                if key in allowed:
                    used.add(key)
                    print(f"  ALLOWED (fails only with SqlRenderRs): {test_id}\n      reason: {allowed[key]}")
                    continue
                regressions += 1
                status = o["status"] if o else "missing"
                print(f"  REGRESSION ({status} only with SqlRenderRs): {test_id}")
                print(messages(o))
                for statement in failed_statements(o, translate_errors):
                    print(statement)
            for test_id in both:
                print(f"  fails with both: {test_id}")
                print(messages(stock[test_id], 500))
            for test_id in fixed:
                print(f"  passes only with SqlRenderRs: {test_id}")
            for test_id in only_ours:
                print(f"  only in the SqlRenderRs run ({ours[test_id]['status']}): {test_id}")

    print("\nSummary")
    print("\n".join(summary))
    stale = [k for k in allowed if k not in used and k[0] in packages]
    for key in stale:
        print(f"allow-list entry not needed (the test passes or does not exist): {' | '.join(key)}")
    if regressions:
        print(f"\n{regressions} test(s) pass with stock SqlRender but not with SqlRenderRs")
        return 1
    print("\nno regressions")
    return 0


if __name__ == "__main__":
    sys.exit(main())
