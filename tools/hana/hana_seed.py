"""Load the Eunomia GiBleed CDM (synthetic data) into HANA as D2E's HANA ground-truth workflow
did when it recorded fixtures/hana/expected_rows (.github/hana-ground-truth/run.py in
OHDSI/Data2Evidence PR 3898), so the corpus statements run on HANA Express over the same data.

usage: hana_seed.py --eunomia <dir of GiBleed_5.3 CSVs> --ddl53 <pg ddl> --ddl54 <pg ddl>

The connection is read from HANA_TEST_URL (hdbsql://user:password@host:port or hdbsqls://…,
`insecure_omit_server_certificate_check` as a query flag), the URL the Rust tests use. Neither
the URL nor the password is printed.

It builds, as run.py does:

- schema EUNOMIA: the CDM tables (columns of CDM 5.4 and 5.3, HANA's types: INTEGER, BIGINT,
  DOUBLE for numeric, NVARCHAR, DATE, TIMESTAMP) with the Eunomia rows;
- schemas CDM, VOCAB, RESULTS, the names of the corpus placeholders ($$SCHEMA$$,
  $$VOCAB_SCHEMA$$, $$RESULT_SCHEMA$$): each table as two views, "TABLE" and "table", each
  with every column under its upper- and lower-case name;
- the objects run.py derives (cohort 1, cohort definition, Achilles analyses 1 and 3, the
  "visit" view, the one-row "t", the empty mock and GDM tables, the UPSERT target).

The DDL parsing and type mapping are tools/hana/eunomia_setup.py's (the same as run.py's).
"""

import argparse
import csv
import datetime
import importlib.util
import os
import sys
import urllib.parse
from collections import OrderedDict

from hdbcli import dbapi


def _eunomia_setup():
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "eunomia_setup.py")
    spec = importlib.util.spec_from_file_location("eunomia_setup", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


setup = _eunomia_setup()

DATA = "EUNOMIA"  # base tables, upper-case columns
CDM = "CDM"
VOCAB = "VOCAB"
RESULTS = "RESULTS"
REQUIRED_TABLES = ("PERSON", "OBSERVATION_PERIOD", "CONDITION_OCCURRENCE", "DRUG_EXPOSURE", "CONCEPT")


def log(*a):
    print(*a, file=sys.stderr, flush=True)


def connect():
    url = urllib.parse.urlsplit(os.environ["HANA_TEST_URL"])
    if url.scheme not in ("hdbsql", "hdbsqls"):
        sys.exit("HANA_TEST_URL must be an hdbsql:// or hdbsqls:// URL")
    options = {}
    if url.scheme == "hdbsqls":
        options["encrypt"] = True
        insecure = "insecure_omit_server_certificate_check" in urllib.parse.parse_qs(
            url.query, keep_blank_values=True)
        options["sslValidateCertificate"] = not insecure
    return dbapi.connect(address=url.hostname, port=url.port,
                         user=urllib.parse.unquote(url.username or ""),
                         password=urllib.parse.unquote(url.password or ""), **options)


def convert(value, typ):
    if value == "":
        return None
    if typ in ("INTEGER", "BIGINT"):
        return int(value)
    if typ == "DOUBLE":
        return float(value)
    if typ == "DATE":
        return datetime.date.fromisoformat(value[:10])
    if typ == "TIMESTAMP":
        return datetime.datetime.fromisoformat(value.rstrip("Z").replace("T", " "))
    return value


def ex(cur, sql):
    """Runs a seed statement; any error stops the seed."""
    try:
        cur.execute(sql)
    except dbapi.Error as e:
        sys.exit(f"seed: {e.errorcode} {e.errortext} :: {sql[:200]}")


def drop_schema(cur, schema):
    """DROP SCHEMA … CASCADE of a schema an earlier run may have left; only its absence
    (HANA error 362, invalid schema name) is tolerated."""
    try:
        cur.execute(f"DROP SCHEMA {schema} CASCADE")
    except dbapi.Error as e:
        if e.errorcode != 362:
            sys.exit(f"seed: {e.errorcode} {e.errortext} :: DROP SCHEMA {schema} CASCADE")


def load(conn, eunomia_dir, ddl53, ddl54):
    tables = OrderedDict()
    for src in (setup.parse_pg_ddl(ddl54), setup.parse_pg_ddl(ddl53)):
        for t, cols in src.items():
            if t in setup.SKIP_TABLES:
                continue
            dst = tables.setdefault(t, OrderedDict())
            for c, ty in cols.items():
                dst.setdefault(c, setup.hana_type(ty))

    cur = conn.cursor()
    for s in (DATA, CDM, VOCAB, RESULTS):
        drop_schema(cur, s)
        ex(cur, f"CREATE SCHEMA {s}")

    for t, cols in tables.items():
        coldefs = ", ".join(f'"{c}" {ty}' for c, ty in cols.items())
        ex(cur, f'CREATE COLUMN TABLE {DATA}."{t}" ({coldefs})')
        path = os.path.join(eunomia_dir, f"{t}.csv")
        n = 0
        if os.path.exists(path):
            with open(path, newline="", encoding="utf-8") as fh:
                reader = csv.reader(fh)
                header = [h.upper() for h in next(reader)]
                keep = [i for i, h in enumerate(header) if h in cols]
                names = [header[i] for i in keep]
                types = [cols[h] for h in names]
                sql = (f'INSERT INTO {DATA}."{t}" ({", ".join(f"{chr(34)}{h}{chr(34)}" for h in names)}) '
                       f'VALUES ({", ".join("?" for _ in names)})')
                batch = []
                for row in reader:
                    batch.append(tuple(convert(row[i], ty) for i, ty in zip(keep, types)))
                    if len(batch) >= 20000:
                        cur.executemany(sql, batch)
                        n += len(batch)
                        batch = []
                if batch:
                    cur.executemany(sql, batch)
                    n += len(batch)
        conn.commit()
        cur.execute(f'SELECT COUNT(*) FROM {DATA}."{t}"')
        loaded = cur.fetchone()[0]
        if loaded != n:
            sys.exit(f"{t}: {n} rows read from the CSV, {loaded} in HANA")
        log(f"loaded {t}: {n} rows")

        # D2E configs address the CDM with upper- and lower-case quoted table and column
        # names; every table under both names, with every column under both cases.
        sel = []
        for c in cols:
            sel.append(f'"{c}"')
            if c.lower() != c:
                sel.append(f'"{c}" AS "{c.lower()}"')
        target = VOCAB if t in setup.VOCAB_TABLES else CDM
        for name in {t, t.lower()}:
            ex(cur, f'CREATE VIEW {target}."{name}" AS SELECT {", ".join(sel)} FROM {DATA}."{t}"')

    for t in REQUIRED_TABLES:
        cur.execute(f'SELECT COUNT(*) FROM {DATA}."{t}"')
        if cur.fetchone()[0] == 0:
            sys.exit(f"Eunomia table {t} is empty after the load")

    derived(cur)
    conn.commit()


def both_case_table(cur, schema, name, cols):
    """Column table with upper-case columns and lower-case generated twins."""
    defs = [f'"{c}" {ty}' for c, ty in cols]
    twins = [f'"{c.lower()}" {ty} GENERATED ALWAYS AS "{c}"' for c, ty in cols
             if c.lower() != c and ty != "NCLOB"]
    ex(cur, f'CREATE COLUMN TABLE {schema}."{name}" ({", ".join(defs + twins)})')


def derived(cur):
    """Objects D2E queries reference that Eunomia does not have (run.py's derived())."""
    cohort_cols = [("COHORT_DEFINITION_ID", "INTEGER"), ("SUBJECT_ID", "INTEGER"),
                   ("COHORT_START_DATE", "DATE"), ("COHORT_END_DATE", "DATE")]
    # Cohort 1: first gastrointestinal hemorrhage (concept 192671) per person.
    cohort_rows = (f"SELECT 1, PERSON_ID, MIN(CONDITION_START_DATE), MIN(CONDITION_START_DATE) "
                   f"FROM {DATA}.CONDITION_OCCURRENCE WHERE CONDITION_CONCEPT_ID = 192671 GROUP BY PERSON_ID")
    for schema in (RESULTS, CDM):
        both_case_table(cur, schema, "COHORT", cohort_cols)
        ex(cur, f'INSERT INTO {schema}."COHORT" (COHORT_DEFINITION_ID, SUBJECT_ID, COHORT_START_DATE, '
                f'COHORT_END_DATE) {cohort_rows}')

    cd_cols = [("COHORT_DEFINITION_ID", "INTEGER"), ("COHORT_DEFINITION_NAME", "NVARCHAR(255)"),
               ("COHORT_DEFINITION_DESCRIPTION", "NVARCHAR(5000)"), ("DEFINITION_TYPE_CONCEPT_ID", "INTEGER"),
               ("COHORT_DEFINITION_SYNTAX", "NCLOB"), ("SUBJECT_CONCEPT_ID", "INTEGER"),
               ("COHORT_INITIATION_DATE", "DATE")]
    both_case_table(cur, RESULTS, "COHORT_DEFINITION", cd_cols)
    ex(cur, f"INSERT INTO {RESULTS}.COHORT_DEFINITION (COHORT_DEFINITION_ID, COHORT_DEFINITION_NAME, "
            f"COHORT_DEFINITION_DESCRIPTION, DEFINITION_TYPE_CONCEPT_ID, COHORT_DEFINITION_SYNTAX, "
            f"SUBJECT_CONCEPT_ID, COHORT_INITIATION_DATE) VALUES (1, 'GI bleed', 'First GI bleed', 0, "
            f"'{{\"name\":\"GI bleed\"}}', 0, '2020-01-01')")

    # D2E GDM views (questionnaires, consent): not part of OMOP, created empty.
    ex(cur, f'CREATE COLUMN TABLE {CDM}."VIEW::GDM.CONSENT_BASE" (PERSON_ID INTEGER, '
            'CONSENT_DETAIL_ID BIGINT, PARENT_CONSENT_DETAIL_ID BIGINT, ATTRIBUTE_GROUP_ID BIGINT, '
            'ATTRIBUTE NVARCHAR(255), "TYPE" NVARCHAR(255), "VALUE" NVARCHAR(255), '
            'STATUS NVARCHAR(255), CREATED_AT TIMESTAMP)')
    ex(cur, f'CREATE COLUMN TABLE {CDM}."VIEW::GDM.QUESTIONNAIRE_RESPONSE_BASE" (PERSON_ID INTEGER, '
            'ID NVARCHAR(255), ITEM_ID NVARCHAR(255), LINK_ID NVARCHAR(255), "TEXT" NVARCHAR(255), '
            '"VALUE" NVARCHAR(255), VALUE_TYPE NVARCHAR(255), VALUECODING_CODE NVARCHAR(255), '
            '"LANGUAGE" NVARCHAR(255), STATUS NVARCHAR(255), AUTHORED TIMESTAMP, '
            'QUESTIONNAIRE_REFERENCE NVARCHAR(255), QUESTIONNAIRE_VERSION NVARCHAR(255), '
            'EXTENSION_EFFECTIVE_DATE_URL NVARCHAR(255), EXTENSION_VALUEDATE NVARCHAR(255))')

    # Achilles results, derived: analysis 1 (persons) and 3 (persons by year of birth).
    ex(cur, f"CREATE COLUMN TABLE {CDM}.ACHILLES_RESULTS (ANALYSIS_ID INTEGER, STRATUM_1 NVARCHAR(255), "
            "STRATUM_2 NVARCHAR(255), STRATUM_3 NVARCHAR(255), STRATUM_4 NVARCHAR(255), "
            "STRATUM_5 NVARCHAR(255), COUNT_VALUE BIGINT)")
    ex(cur, f"INSERT INTO {CDM}.ACHILLES_RESULTS (ANALYSIS_ID, COUNT_VALUE) "
            f"SELECT 1, COUNT(*) FROM {DATA}.PERSON")
    ex(cur, f"INSERT INTO {CDM}.ACHILLES_RESULTS (ANALYSIS_ID, STRATUM_1, COUNT_VALUE) "
            f"SELECT 3, TO_NVARCHAR(YEAR_OF_BIRTH), COUNT(*) FROM {DATA}.PERSON GROUP BY YEAR_OF_BIRTH")

    # Generic date-range table of the Property/Operator templates, derived from visits.
    ex(cur, f'CREATE VIEW {CDM}."visit" AS SELECT PERSON_ID AS "patient_id", '
            f'VISIT_START_DATE AS "start", VISIT_END_DATE AS "end" FROM {DATA}.VISIT_OCCURRENCE')

    # One-row table the config-expression fragments select from.
    ex(cur, f'CREATE COLUMN TABLE {CDM}."t" (ID INTEGER)')
    ex(cur, f'INSERT INTO {CDM}."t" VALUES (1)')

    # Mock-config tables of the DomainValuesSvc spec, empty.
    ex(cur, f'CREATE COLUMN TABLE {CDM}."FACT_TABLE" ("PATIENT_ID" INTEGER)')
    ex(cur, f'CREATE COLUMN TABLE {CDM}."DIM_TABLE" ("PATIENT_ID" INTEGER, "DIM_ID" INTEGER, '
            '"DIM_VALUE" NVARCHAR(255))')
    ex(cur, f'CREATE COLUMN TABLE {CDM}."DIM_ATTRIBUTE_TABLE" ("DIM_ID" INTEGER, '
            '"ATTRIBUTE_VALUE" NVARCHAR(255))')

    # MRI config store (FFHConfig upsert target).
    ex(cur, f'CREATE COLUMN TABLE {CDM}."ConfigDbModels_UserDefaultConfig" ("User" NVARCHAR(256) NOT NULL, '
            '"ConfigType" NVARCHAR(40) NOT NULL, "ConfigId" NVARCHAR(40), "ConfigVersion" NVARCHAR(20), '
            'PRIMARY KEY ("User", "ConfigType"))')


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--eunomia", required=True)
    ap.add_argument("--ddl53", required=True)
    ap.add_argument("--ddl54", required=True)
    a = ap.parse_args()
    conn = connect()
    conn.setautocommit(False)
    load(conn, a.eunomia, a.ddl53, a.ddl54)
    conn.close()


if __name__ == "__main__":
    main()
