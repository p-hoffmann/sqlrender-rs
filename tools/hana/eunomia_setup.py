"""Setup SQL that gives PostgreSQL and DuckDB the schema HANA had when fixtures/hana/expected_rows
was recorded (D2E's HANA ground-truth workflow, .github/hana-ground-truth/run.py in
OHDSI/Data2Evidence PR 3898).

usage: eunomia_setup.py --eunomia <dir of GiBleed_5.3 CSVs> --ddl53 <pg ddl> --ddl54 <pg ddl> --out <dir>

Writes <out>/postgresql.sql (a psql script: it loads the CSVs with \\copy) and <out>/duckdb.sql
(read_csv with absolute paths). Both build:

- schema eunomia: the CDM tables (columns of CDM 5.4 and 5.3, HANA's types: integer, double
  for numeric, varchar, date, timestamp) with the Eunomia rows, converted as run.py converts
  them (empty → NULL, dates from the first 10 characters, timestamps without 'T' and 'Z');
- schemas cdm, vocab, results: the names the corpus placeholders are translated to;
- the objects run.py derives (cohort 1, cohort definition, Achilles analyses 1 and 3, the
  "visit" view, the one-row "t", the empty mock and GDM tables, the UPSERT target).

HANA folds unquoted names to upper case, PostgreSQL to lower case. On PostgreSQL every HANA
object named in upper case is a view under that name with HANA's columns, and a second view
under the lower-case name whose upper-case columns without a lower-case twin are lower case,
so `x.col` and `"X"."COL"` resolve as on HANA. DuckDB matches names without regard to case,
so it has one object per name with one column per name.

Session state (search path, the plugin patient table) is set up by the test.
"""

import argparse
import csv
import os
import re
from collections import OrderedDict

DATA, CDM, VOCAB, RESULTS = "eunomia", "cdm", "vocab", "results"
VOCAB_TABLES = {
    "CONCEPT", "VOCABULARY", "DOMAIN", "CONCEPT_CLASS", "CONCEPT_RELATIONSHIP", "RELATIONSHIP",
    "CONCEPT_SYNONYM", "CONCEPT_ANCESTOR", "SOURCE_TO_CONCEPT_MAP", "DRUG_STRENGTH",
}
SKIP_TABLES = {"COHORT", "COHORT_DEFINITION", "ATTRIBUTE_DEFINITION"}


def parse_pg_ddl(path):
    tables = OrderedDict()
    cur = None
    for line in open(path, encoding="utf-8"):
        m = re.match(r"\s*CREATE TABLE @cdmDatabaseSchema\.(\w+)", line)
        if m:
            cur = tables.setdefault(m.group(1).upper(), OrderedDict())
            continue
        m = re.match(r"\s+(\w+)\s+(\w+(?:\(\d+\))?)", line)
        if cur is not None and m:
            cur.setdefault(m.group(1).upper(), m.group(2).lower())
        if ");" in line:
            cur = None
    return tables


def hana_type(pg):
    if pg in ("integer", "bigint", "date", "timestamp"):
        return pg.upper()
    if pg == "numeric":
        return "DOUBLE"
    if pg == "text":
        return "NVARCHAR(5000)"
    m = re.match(r"varchar\((\d+)\)", pg)
    if m:
        return f"NVARCHAR({m.group(1)})"
    raise ValueError(pg)


def sql_type(hana, engine):
    if hana == "DOUBLE":
        return "DOUBLE PRECISION" if engine == "postgresql" else "DOUBLE"
    if hana.startswith("NVARCHAR"):
        return "VARCHAR" + hana[len("NVARCHAR"):] if engine == "postgresql" else "VARCHAR"
    if hana == "NCLOB":
        return "TEXT" if engine == "postgresql" else "VARCHAR"
    return hana


def q(name):
    return '"' + name.replace('"', '""') + '"'


def is_upper(name):
    return name == name.upper() and name != name.lower()


class Out:
    def __init__(self, engine):
        self.engine = engine
        self.lines = []

    def add(self, sql):
        self.lines.append(sql.rstrip(";") + ";")

    def ty(self, hana):
        return sql_type(hana, self.engine)

    def object(self, schema, name, columns, select_from):
        """A HANA object `schema.name` with `columns` [(name, hana type)], read from
        `select_from` (a relation with those columns)."""
        if self.engine == "duckdb":
            cols = ", ".join(q(c) for c, _ in columns)
            self.add(f"CREATE VIEW {schema}.{q(name)} AS SELECT {cols} FROM {select_from}")
            return
        hana_cols = [(c, c) for c, _ in columns]  # (output name, source column)
        self.view(schema, name, hana_cols, select_from)
        if is_upper(name):
            names = {n for n, _ in hana_cols}
            lower = [(n.lower() if is_upper(n) and n.lower() not in names else n, s)
                     for n, s in hana_cols]
            self.view(schema, name.lower(), lower, select_from)

    def view(self, schema, name, cols, select_from):
        sel = ", ".join(q(s) if s == n else f"{q(s)} AS {q(n)}" for n, s in cols)
        self.add(f"CREATE VIEW {schema}.{q(name)} AS SELECT {sel} FROM {select_from}")


def load_table(out, table, cols, csv_path):
    """Base table eunomia."TABLE" and, if there is a CSV, its rows."""
    defs = ", ".join(f"{q(c)} {out.ty(t)}" for c, t in cols.items())
    out.add(f"CREATE TABLE {DATA}.{q(table)} ({defs})")
    if not os.path.exists(csv_path):
        return
    with open(csv_path, newline="", encoding="utf-8") as fh:
        header = [h.upper() for h in next(csv.reader(fh))]
    stage = q("stage_" + table)
    keep = [h for h in header if h in cols]

    def conv(h):
        t = cols[h]
        v = f"NULLIF({q(h)}, '')"
        if t == "DATE":
            return f"CAST(LEFT({v}, 10) AS DATE)"
        if t == "TIMESTAMP":
            return f"CAST(REPLACE(RTRIM({v}, 'Z'), 'T', ' ') AS TIMESTAMP)"
        if t in ("INTEGER", "BIGINT", "DOUBLE"):
            return f"CAST({v} AS {out.ty(t)})"
        return v

    path = os.path.abspath(csv_path)
    if out.engine == "postgresql":
        out.add(f"CREATE TEMP TABLE {stage} ({', '.join(f'{q(h)} TEXT' for h in header)})")
        out.lines.append(f"\\copy {stage} FROM '{path}' WITH (FORMAT csv, HEADER true)")
    else:
        out.add(f"CREATE TEMP TABLE {stage} AS SELECT * FROM read_csv('{path}', header = true, "
                f"all_varchar = true, quote = '\"', escape = '\"')")
    out.add(f"INSERT INTO {DATA}.{q(table)} ({', '.join(q(h) for h in keep)}) "
            f"SELECT {', '.join(conv(h) for h in keep)} FROM {stage}")
    out.add(f"DROP TABLE {stage}")


def both_case_table(out, schema, name, cols):
    """run.py's both_case_table: a table with upper-case columns and lower-case generated twins
    (not for NCLOB), the twins after all base columns. Stored as base table eunomia."<schema>_<name>"
    behind views (PostgreSQL views take INSERTs)."""
    defs = ", ".join(f"{q(c)} {out.ty(t)}" for c, t in cols)
    if out.engine == "duckdb":
        # DuckDB views take no INSERT; its names ignore case, so the table itself will do.
        out.add(f"CREATE TABLE {schema}.{q(name)} ({defs})")
        return f"{schema}.{q(name)}"
    base = f"{DATA}.{q(schema + '_' + name)}"
    out.add(f"CREATE TABLE {base} ({defs})")
    hana_cols = [(c, c) for c, _ in cols] + [(c.lower(), c) for c, t in cols
                                              if c.lower() != c and t != "NCLOB"]
    out.view(schema, name, hana_cols, base)
    names = {n for n, _ in hana_cols}
    out.view(schema, name.lower(),
             [(n.lower() if is_upper(n) and n.lower() not in names else n, s) for n, s in hana_cols],
             base)
    return base


def table(out, schema, name, cols, rows_sql=None):
    """A plain HANA column table (upper-case columns as written unquoted in run.py)."""
    base = f"{DATA}.{q(schema + '_' + name)}"
    defs = ", ".join(f"{q(c)} {out.ty(t)}" for c, t in cols)
    out.add(f"CREATE TABLE {base} ({defs})")
    if rows_sql:
        out.add(f"INSERT INTO {base} {rows_sql}")
    out.object(schema, name, cols, base)


def derived(out):
    cohort_cols = [("COHORT_DEFINITION_ID", "INTEGER"), ("SUBJECT_ID", "INTEGER"),
                   ("COHORT_START_DATE", "DATE"), ("COHORT_END_DATE", "DATE")]
    cohort_rows = (f'SELECT 1, "PERSON_ID", MIN("CONDITION_START_DATE"), MIN("CONDITION_START_DATE") '
                   f'FROM {DATA}."CONDITION_OCCURRENCE" WHERE "CONDITION_CONCEPT_ID" = 192671 '
                   f'GROUP BY "PERSON_ID"')
    for schema in (RESULTS, CDM):
        base = both_case_table(out, schema, "COHORT", cohort_cols)
        out.add(f"INSERT INTO {base} {cohort_rows}")

    cd_cols = [("COHORT_DEFINITION_ID", "INTEGER"), ("COHORT_DEFINITION_NAME", "NVARCHAR(255)"),
               ("COHORT_DEFINITION_DESCRIPTION", "NVARCHAR(5000)"), ("DEFINITION_TYPE_CONCEPT_ID", "INTEGER"),
               ("COHORT_DEFINITION_SYNTAX", "NCLOB"), ("SUBJECT_CONCEPT_ID", "INTEGER"),
               ("COHORT_INITIATION_DATE", "DATE")]
    base = both_case_table(out, RESULTS, "COHORT_DEFINITION", cd_cols)
    out.add(f"INSERT INTO {base} VALUES (1, 'GI bleed', 'First GI bleed', 0, "
            "'{\"name\":\"GI bleed\"}', 0, DATE '2020-01-01')")

    table(out, CDM, "VIEW::GDM.CONSENT_BASE", [
        ("PERSON_ID", "INTEGER"), ("CONSENT_DETAIL_ID", "BIGINT"), ("PARENT_CONSENT_DETAIL_ID", "BIGINT"),
        ("ATTRIBUTE_GROUP_ID", "BIGINT"), ("ATTRIBUTE", "NVARCHAR(255)"), ("TYPE", "NVARCHAR(255)"),
        ("VALUE", "NVARCHAR(255)"), ("STATUS", "NVARCHAR(255)"), ("CREATED_AT", "TIMESTAMP")])
    table(out, CDM, "VIEW::GDM.QUESTIONNAIRE_RESPONSE_BASE", [
        ("PERSON_ID", "INTEGER"), ("ID", "NVARCHAR(255)"), ("ITEM_ID", "NVARCHAR(255)"),
        ("LINK_ID", "NVARCHAR(255)"), ("TEXT", "NVARCHAR(255)"), ("VALUE", "NVARCHAR(255)"),
        ("VALUE_TYPE", "NVARCHAR(255)"), ("VALUECODING_CODE", "NVARCHAR(255)"),
        ("LANGUAGE", "NVARCHAR(255)"), ("STATUS", "NVARCHAR(255)"), ("AUTHORED", "TIMESTAMP"),
        ("QUESTIONNAIRE_REFERENCE", "NVARCHAR(255)"), ("QUESTIONNAIRE_VERSION", "NVARCHAR(255)"),
        ("EXTENSION_EFFECTIVE_DATE_URL", "NVARCHAR(255)"), ("EXTENSION_VALUEDATE", "NVARCHAR(255)")])

    achilles = [("ANALYSIS_ID", "INTEGER")] + [(f"STRATUM_{i}", "NVARCHAR(255)") for i in range(1, 6)] \
        + [("COUNT_VALUE", "BIGINT")]
    table(out, CDM, "ACHILLES_RESULTS", achilles,
          f'SELECT 1, NULL, NULL, NULL, NULL, NULL, COUNT(*) FROM {DATA}."PERSON" UNION ALL '
          f'SELECT 3, CAST("YEAR_OF_BIRTH" AS VARCHAR), NULL, NULL, NULL, NULL, COUNT(*) '
          f'FROM {DATA}."PERSON" GROUP BY "YEAR_OF_BIRTH"')

    out.add(f'CREATE VIEW {CDM}."visit" AS SELECT "PERSON_ID" AS "patient_id", '
            f'"VISIT_START_DATE" AS "start", "VISIT_END_DATE" AS "end" FROM {DATA}."VISIT_OCCURRENCE"')

    table(out, CDM, "t", [("ID", "INTEGER")], "VALUES (1)")
    table(out, CDM, "FACT_TABLE", [("PATIENT_ID", "INTEGER")])
    table(out, CDM, "DIM_TABLE", [("PATIENT_ID", "INTEGER"), ("DIM_ID", "INTEGER"),
                                  ("DIM_VALUE", "NVARCHAR(255)")])
    table(out, CDM, "DIM_ATTRIBUTE_TABLE", [("DIM_ID", "INTEGER"), ("ATTRIBUTE_VALUE", "NVARCHAR(255)")])

    out.add(f'CREATE TABLE {CDM}."ConfigDbModels_UserDefaultConfig" ("User" VARCHAR(256) NOT NULL, '
            '"ConfigType" VARCHAR(40) NOT NULL, "ConfigId" VARCHAR(40), "ConfigVersion" VARCHAR(20), '
            'PRIMARY KEY ("User", "ConfigType"))')


def generate(engine, eunomia, ddl53, ddl54):
    tables = OrderedDict()
    for src in (parse_pg_ddl(ddl54), parse_pg_ddl(ddl53)):
        for t, cols in src.items():
            if t in SKIP_TABLES:
                continue
            dst = tables.setdefault(t, OrderedDict())
            for c, ty in cols.items():
                dst.setdefault(c, hana_type(ty))
    out = Out(engine)
    if engine == "postgresql":
        out.lines.append("\\set ON_ERROR_STOP on")
        out.add("SET client_min_messages = warning")
    for s in (DATA, CDM, VOCAB, RESULTS):
        out.add(f"DROP SCHEMA IF EXISTS {s} CASCADE")
        out.add(f"CREATE SCHEMA {s}")
    for t, cols in tables.items():
        load_table(out, t, cols, os.path.join(eunomia, f"{t}.csv"))
        target = VOCAB if t in VOCAB_TABLES else CDM
        columns = list(cols.items())
        base = f"{DATA}.{q(t)}"
        if engine == "duckdb":
            out.add(f"CREATE VIEW {target}.{q(t)} AS SELECT * FROM {base}")
            continue
        # run.py: two views, "T" and "t", each with every column under both cases.
        twins = []
        for c, _ in columns:
            twins.append((c, c))
            if c.lower() != c:
                twins.append((c.lower(), c))
        for name in (t, t.lower()):
            out.view(target, name, twins, base)
    derived(out)
    return "\n".join(out.lines) + "\n"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--eunomia", required=True)
    ap.add_argument("--ddl53", required=True)
    ap.add_argument("--ddl54", required=True)
    ap.add_argument("--out", required=True)
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    for engine in ("postgresql", "duckdb"):
        with open(os.path.join(a.out, f"{engine}.sql"), "w", encoding="utf-8") as fh:
            fh.write(generate(engine, a.eunomia, a.ddl53, a.ddl54))


if __name__ == "__main__":
    main()
