#!/usr/bin/env bash
# Usage: touched_engines.sh BASE_SHA
# Prints a JSON array of the engine slugs (Engine::slug()) whose probes a change must run, from
# `git diff --name-only BASE_SHA...HEAD`. DuckDB is never listed: it always runs. Only engines
# with a probe executor (tests/common/probe/exec_<x>.rs) are listed, since naming another in
# PROBE_ENGINES fails the run.
#   - an engine's own files (engine/semantics/<e>.rs, probe/exec_<e>.rs, fixtures/probes/seed/<e>.sql,
#     fixtures/probes/expect/*<e>*.toml) select that engine;
#   - DuckDB's own files (semantics/duckdb.rs, exec_duckdb.rs, seed/duckdb.sql) and pairs.toml,
#     the reference side of every pair, select every engine (`duckdb` itself is never listed);
#   - the shared machinery (other files under engine/, ast/exact/, ast/pipeline/, ast/params/,
#     ast/engines/table.rs and profile.rs, src/pushdown.rs, the probe runner, format, cells and
#     mod, tests/probes.rs, probes.jsonl, the crate's Cargo.toml (its engine features), Cargo.lock,
#     which pins polyglot and so each pair's spelling, and probes.yml) selects every engine;
#   - anything else selects none: `[]`.
# A selected engine also selects the engines it is paired with in pairs.toml (besides DuckDB and
# PostgreSQL, which every job connects): a PostgreSQL-only change runs the hana<>postgresql
# pairs, which only the hana job can.
# `touched_engines.sh all` prints every engine with an executor. GIT_C (a directory, default .)
# names the repository.
set -euo pipefail

base=${1:?usage: touched_engines.sh BASE_SHA}
repo=${GIT_C:-.}
crate=crates/sqlrender-core
probe_dir=$crate/tests/common/probe

# The engines with an executor, as slugs.
available=()
for f in "$repo/$probe_dir"/exec_*.rs; do
  [ -e "$f" ] || continue
  x=$(basename "$f" .rs)
  x=${x#exec_}
  case "$x" in
    duckdb) continue ;;
    postgres) x=postgresql ;;
    mssql) x=sqlserver ;;
  esac
  available+=("$x")
done

all=0
declare -A hit=()
classify() {
  local path=$1 e b
  case "$path" in
    # DuckDB is the reference side of every pair: its files select every engine.
    "$crate"/src/engine/semantics/mod.rs | "$crate"/src/engine/semantics/duckdb.rs) all=1 ;;
    "$crate"/src/engine/semantics/*.rs)
      e=$(basename "$path" .rs); hit[$e]=1 ;;
    "$crate"/src/engine/*) all=1 ;;
    "$crate"/src/ast/exact/* | "$crate"/src/ast/pipeline/* | "$crate"/src/ast/params/*) all=1 ;;
    "$crate"/src/ast/engines/table.rs | "$crate"/src/ast/engines/profile.rs) all=1 ;;
    "$crate"/src/pushdown.rs | "$crate"/Cargo.toml | .github/workflows/probes.yml) all=1 ;;
    "$probe_dir"/runner.rs | "$probe_dir"/format.rs | "$probe_dir"/cells.rs | "$probe_dir"/mod.rs | "$crate"/tests/probes.rs) all=1 ;;
    "$probe_dir"/exec_duckdb.rs | fixtures/probes/seed/duckdb.sql | fixtures/probes/pairs.toml) all=1 ;;
    "$probe_dir"/exec_*.rs)
      e=$(basename "$path" .rs); e=${e#exec_}
      case "$e" in postgres) e=postgresql ;; mssql) e=sqlserver ;; esac
      hit[$e]=1 ;;
    fixtures/probes/probes.jsonl | Cargo.lock) all=1 ;;
    fixtures/probes/seed/*.sql)
      e=$(basename "$path" .sql); hit[$e]=1 ;;
    fixtures/probes/expect/*.toml)
      # <from>-<to>.toml: both engines are touched.
      b=$(basename "$path" .toml)
      for e in $(printf '%s' "$b" | tr '-' ' '); do hit[$e]=1; done ;;
  esac
}
if [ "$base" = all ]; then
  all=1
else
  while IFS= read -r path; do
    classify "$path"
  done < <(git -C "$repo" diff --name-only "$base"...HEAD)
fi

# The engines each selected engine is paired with (pairs.toml's `from`/`to` lines, in order).
partners=()
from=
while IFS= read -r line; do
  case "$line" in
    from\ =\ *) from=${line#from = }; from=${from//\"/} ;;
    to\ =\ *)
      to=${line#to = }; to=${to//\"/}
      partners+=("$from $to" "$to $from") ;;
  esac
done < "$repo/fixtures/probes/pairs.toml"
for pair in "${partners[@]}"; do
  read -r a b <<< "$pair"
  case "$b" in duckdb | postgresql) continue ;; esac
  if [ -n "${hit[$a]:-}" ]; then hit[$b]=1; fi
done

out=()
for e in "${available[@]}"; do
  if [ "$all" = 1 ] || [ -n "${hit[$e]:-}" ]; then
    out+=("$e")
  fi
done

printf '['
sep=
for e in "${out[@]}"; do
  printf '%s"%s"' "$sep" "$e"
  sep=,
done
printf ']\n'
