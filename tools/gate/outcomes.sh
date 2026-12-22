#!/usr/bin/env bash
# Prints the probe and gate outcome lines of a CI run, sorted, so two runs can be diffed:
#   diff <(tools/gate/outcomes.sh RUN_A) <(tools/gate/outcomes.sh RUN_B)
set -euo pipefail
[ $# -eq 1 ] || { echo "usage: $0 RUN_ID" >&2; exit 2; }
gh run view "$1" --log \
  | sed -E 's/^[^\t]*\t[^\t]*\t[^ ]+ //' \
  | grep -E '^(  (agrees|unsupported|[a-z]+-error|not-admitted|FAILED|skipped) +[^ ]+|gate \[[a-z]+\] .*|.*: [0-9]+ probes, .*|pair [a-z]+>[a-z]+: .*)' \
  | sort
