#!/usr/bin/env python3
"""Record sqlglot's tsql-sourced dialect test pairs.

Usage: python3 -I tools/record_sqlglot_vectors.py [--ref v30.27.0|latest]
                [--out fixtures/sqlglot/tsql_vectors.json] [--clone-dir DIR]
Shallow-clones sqlglot at --ref into a temp dir, installs it into a temp venv,
and runs the recorder in a subprocess (so the repo is never touched).
"""
import argparse, json, os, subprocess, sys, tempfile, shutil

REPO = "https://github.com/tobymao/sqlglot.git"

CHILD = r'''
import json, sys, unittest, collections
sys.path.insert(0, sys.argv[1])
from tests.dialects import test_dialect as td
V = td.Validator; rec = []
oi, oa = V.validate_identity, V.validate_all
def vi(self, sql, write_sql=None, pretty=False, *a, **k):
    rec.append(dict(src=self.dialect, dst=self.dialect, sql=sql, expected=write_sql or sql, pretty=pretty, mod=type(self).__module__))
    return oi(self, sql, write_sql, pretty, *a, **k)
def va(self, sql, read=None, write=None, pretty=False, identify=False):
    for d, s in (read or {}).items():
        rec.append(dict(src=d, dst=self.dialect, sql=s, expected=sql, pretty=pretty, mod=type(self).__module__))
    for d, s in (write or {}).items():
        rec.append(dict(src=self.dialect, dst=d, sql=sql, expected=s, pretty=pretty, mod=type(self).__module__))
    return oa(self, sql, read, write, pretty, identify)
V.validate_identity, V.validate_all = vi, va
suite = unittest.defaultTestLoader.discover(sys.argv[1] + "/tests/dialects", top_level_dir=sys.argv[1])
r = unittest.TextTestRunner(verbosity=0, stream=open("/dev/null", "w")).run(suite)
print("tests run", r.testsRun, "failures", len(r.failures), "errors", len(r.errors), "raw vectors", len(rec), file=sys.stderr)
cases, n = [], collections.Counter()
for x in rec:
    if str(x["src"]) != "tsql": continue
    if not isinstance(x["sql"], str) or not isinstance(x["expected"], str): continue
    m = x["mod"].split(".")[-1]
    n[m] += 1
    cases.append(dict(id=f"{m}:{n[m]}", src="tsql", dst=None if x["dst"] is None else str(x["dst"]), sql=x["sql"],
                      expected=x["expected"], pretty=bool(x["pretty"])))
json.dump(cases, open(sys.argv[2], "w"), default=str)
'''

def run(cmd, **kw):
    subprocess.run(cmd, check=True, **kw)

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--ref", default="v30.27.0")
    ap.add_argument("--out", default="fixtures/sqlglot/tsql_vectors.json")
    ap.add_argument("--clone-dir", default=None, help="work dir (default: fresh mktemp -d, removed after)")
    a = ap.parse_args()
    work = a.clone_dir or tempfile.mkdtemp(prefix="sqlglot-rec-")
    os.makedirs(work, exist_ok=True)
    try:
        ref = a.ref
        if ref == "latest":
            out = subprocess.run(["git", "ls-remote", "--tags", "--refs", REPO], check=True, capture_output=True, text=True).stdout
            tags = [l.split("refs/tags/")[1] for l in out.splitlines()]
            def key(t):
                try: return tuple(int(p) for p in t.lstrip("v").split("."))
                except ValueError: return ()
            ref = max((t for t in tags if t.startswith("v") and key(t)), key=key)
        clone = os.path.join(work, "sqlglot")
        if not os.path.isdir(clone):
            run(["git", "clone", "--depth", "1", "--branch", ref, REPO, clone])
        venv = os.path.join(work, "venv")
        if not os.path.isdir(venv):
            run([sys.executable, "-m", "venv", venv])
            run([os.path.join(venv, "bin", "pip"), "install", "-q", "-e", clone])
        tmp_out = os.path.join(work, "raw.json")
        child = os.path.join(work, "child.py"); open(child, "w").write(CHILD)
        run([os.path.join(venv, "bin", "python"), "-I", child, clone, tmp_out])
        cases = json.load(open(tmp_out))
        os.makedirs(os.path.dirname(os.path.abspath(a.out)), exist_ok=True)
        with open(a.out, "w") as f:
            json.dump({"sqlglot_ref": ref, "cases": cases}, f, indent=1, ensure_ascii=False)
            f.write("\n")
        print(f"sqlglot {ref}: {len(cases)} tsql-sourced cases -> {a.out}")
    finally:
        if not a.clone_dir: shutil.rmtree(work, ignore_errors=True)

main()
