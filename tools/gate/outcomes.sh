#!/usr/bin/env bash
# Prints the probe and gate outcome lines of a CI run, sorted, so two runs can be diffed:
#   diff <(tools/gate/outcomes.sh RUN_A) <(tools/gate/outcomes.sh RUN_B)
# Reads each job's log through the API (`gh run view --log` returns nothing for some runs).
set -euo pipefail
[ $# -eq 1 ] || { echo "usage: $0 RUN_ID" >&2; exit 2; }
repo=${GH_REPO:-$(gh repo view --json nameWithOwner -q .nameWithOwner)}
gh api "repos/$repo/actions/runs/$1/jobs?per_page=100" -q '.jobs[].id' | while read -r job; do
  gh api "repos/$repo/actions/jobs/$job/logs" | sed -E 's/^[0-9T:.-]+Z //'
done \
  | grep -E '^(  (agrees|unsupported|[a-z]+-error|not-admitted|FAILED|skipped) +[^ ]+|gate \[[a-z]+\] .*|.*: [0-9]+ probes, .*|pair [a-z]+>[a-z]+: .*)' \
  | sort || true
