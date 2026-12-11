#!/usr/bin/env bash
# Usage: HADES_VARIANT=stock|ours tools/hades/run.sh <package> <source directory> <output directory>
#
# Runs the testthat suite of a HADES package (its source at the release tag, in <source
# directory>) against the installed package, once per database run the package needs, and writes
# <run>.xml, <run>.json and <run>.log per run to <output directory>. The R library path decides
# which SqlRender is used; run_tests.R checks it matches HADES_VARIANT. Needs the databases of
# env.sh, loaded by load_cdm.R.
set -euo pipefail
package=$1
source=$(cd "$2" && pwd)
out=$(mkdir -p "$3" && cd "$3" && pwd)
here=$(cd "$(dirname "$0")" && pwd)
. "$here/env.sh"

# A copy of the tests, so a patch never touches the source. tools/hades/patches holds, per
# package, a sed script for setup.R, R code appended to setup.R, and an extra test file.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp -R "$source/tests/testthat" "$work/testthat"
if [ -f "$here/patches/$package-setup.sed" ]; then
  sed -i -f "$here/patches/$package-setup.sed" "$work/testthat/setup.R"
fi
if [ -f "$here/patches/$package-setup.R" ]; then
  cat "$here/patches/$package-setup.R" >> "$work/testthat/setup.R"
fi
if [ -f "$here/patches/$package-test.R" ]; then
  cp "$here/patches/$package-test.R" "$work/testthat/test-zzz-hades.R"
fi

# The runs: FeatureExtraction tests one database per run, chosen by options(dbms); the other
# packages test every database their environment variables name in one run.
case "$package" in
  FeatureExtraction) runs=("sqlite" "postgresql" "sql server") ;;
  *) runs=("") ;;
esac

status=0
for dbms in "${runs[@]}"; do
  name=${dbms:-all}
  name=${name// /_}
  echo "::group::$package ($HADES_VARIANT, $name)"
  (cd "$work/testthat" && Rscript "$here/run_tests.R" "$package" "$work/testthat" "$out/$name" ${dbms:+"$dbms"}) \
    2>&1 | tee "$out/$name.log" || status=1
  echo "::endgroup::"
  if [ ! -f "$out/$name.json" ]; then
    echo "$package ($name): the test run wrote no results" >&2
    status=1
  fi
done
exit $status
