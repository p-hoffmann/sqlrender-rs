#!/usr/bin/env python3
"""Render WebAPI's Data Sources report SQL as WebAPI sends it to a trexdb source.

Usage: render_cdmresults.py <WebAPI checkout> <sqlrender CLI> <out dir>

Writes fixtures/webapi_cdmresults: one file per template under
src/main/resources/resources/cdmresults/sql/report (drilldowns, drilldown summaries, treemaps,
dashboard, person, death, data density and observation period reports), each the DuckDB
statement trex receives for it, for the pushdown corpus test (tests/webapi_cdmresults.rs).

Each template goes through what WebAPI's CDMResultsAnalysisRunner and PreparedStatementRenderer
do (WebAPI webapi-3.0):

- PreparedSqlRender.removeSqlComments (`--` to the end of the line, `/* ... */`);
- the schema placeholders replaced by the source's table qualifiers: here trex's names of an
  attached HANA database, catalog `h`, results schema `RESULTSDEID`, vocabulary (and CDM)
  schema `CDMDEID`;
- fixPreparedStatementSql: `'@conceptId'` (and `@conceptId`) becomes `?`, bound to the
  Integer concept id;
- SqlTranslate.translateSingleStatementSql to the source dialect `trexdb` (this repository's
  `sqlrender translate --target trexdb`, the jar WebAPI runs with).

The PostgreSQL JDBC driver then numbers the `?` as `$1`, which is what trex's DuckDB sees, with
type INTEGER.
"""

import pathlib
import re
import subprocess
import sys

REPORT = "src/main/resources/resources/cdmresults/sql/report"
SCHEMAS = {
    "@results_database_schema": "h.RESULTSDEID",
    "@vocab_database_schema": "h.CDMDEID",
    "@cdm_database_schema": "h.CDMDEID",
}


def render(sql, cli):
    sql = re.sub(r"--.*", "", sql)
    sql = re.sub(r"/\*([\S\s]+?)\*/", "", sql)
    for placeholder, qualifier in SCHEMAS.items():
        sql = sql.replace(placeholder, qualifier)
    for spelling in ("'%@conceptId%'", "'@conceptId'", "@conceptId"):
        sql = sql.replace(spelling, "?")
    out = subprocess.run(
        [cli, "translate", "--target", "trexdb"],
        input=sql,
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()
    # The JDBC driver's numbering of the (at most one) `?`.
    assert out.count("?") <= 1, out
    return out.replace("?", "$1") + "\n"


def main(webapi, cli, out_dir):
    root = pathlib.Path(webapi) / REPORT
    out = pathlib.Path(out_dir)
    out.mkdir(parents=True, exist_ok=True)
    for path in sorted(root.rglob("*.sql")):
        name = str(path.relative_to(root)).replace("/", "__")
        (out / name).write_text(render(path.read_text(), cli))


if __name__ == "__main__":
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    main(*sys.argv[1:])
