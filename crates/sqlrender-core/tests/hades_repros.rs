//! Regression tests for the causes of the statements that failed in the HADES comparison
//! (`hades` workflow, run 48691853812): one minimal repro per distinct cause, each naming the
//! HADES test it comes from.

use sqlrender_core::{supported_dialects, translate, TargetDialect, TranslateOptions};

fn to(dialect: TargetDialect, sql: &str) -> String {
    translate(sql, dialect, &TranslateOptions::default())
        .unwrap_or_else(|e| panic!("{sql}\n=> {e:?}"))
}

fn parses_as(out: &str, dialect: &str) {
    if let Err(e) = polyglot_sql::parse_by_name(out, dialect) {
        panic!("not {dialect}: {e}\n{out}");
    }
}

/// CohortGenerator (19 tests, e.g. test-CohortConstructionAndStats.R "Create cohorts with
/// stats, Incremental = F, Gather Results") and DataQualityDashboard test-executeDqChecks.R
/// "Execute FIELD checks on Synthea/Eunomia" and test-plausibleAfterBirth.R, on SQLite:
/// `near "ISNULL": syntax error`. A two-argument `COALESCE` comes out as `ISNULL` (polyglot's
/// T-SQL source pass), from DQD's field_plausible_after_birth.sql /
/// field_plausible_temporal_after.sql and Circe cohort SQL.
#[test]
fn sqlite_two_argument_coalesce_is_not_isnull() {
    let out = to(
        TargetDialect::Sqlite,
        "SELECT a FROM t WHERE x < COALESCE(CAST(y AS DATE), CAST(z AS DATE))",
    );
    assert!(!out.to_ascii_uppercase().contains("ISNULL"), "{out}");
    parses_as(&out, "sqlite");
}

/// Achilles test-zzz-hades.R "Achilles analyses ran without SQL errors" (analyses 110,
/// 1410, 1411, 1412) and, as a consequence, test-postgres.R "Achilles Postgresql Execution"
/// (`relation "scratch.achilles_results" does not exist`), on PostgreSQL:
/// `function make_date(numeric, numeric, integer) does not exist`.
#[test]
fn postgresql_datefromparts_parts_are_integers() {
    let out = to(
        TargetDialect::PostgreSql,
        "SELECT DATEFROMPARTS(YEAR(payer_plan_period_start_date), \
         MONTH(payer_plan_period_start_date), 1) AS stratum_1 FROM cdm.payer_plan_period",
    );
    assert!(
        !out.to_ascii_uppercase().contains("MAKE_DATE(EXTRACT("),
        "EXTRACT returns numeric on PostgreSQL: {out}"
    );
    parses_as(&out, "postgresql");
}

/// DatabaseConnector test-insertTable.R "Insert data (postgresql)": `column "booleans" is of
/// type bit but expression is of type boolean`. insertTable creates the table with a
/// `BOOLEAN` column, which comes out as `BIT`.
#[test]
fn postgresql_boolean_column_stays_boolean() {
    let out = to(
        TargetDialect::PostgreSql,
        "CREATE TABLE #temp (person_id INT, booleans BOOLEAN);",
    );
    assert!(out.to_ascii_uppercase().contains("BOOLEAN"), "{out}");
    assert!(!out.to_ascii_uppercase().contains("BIT"), "{out}");
}

/// The same `insertTable` shape with the values written as literals: `column "booleans" is
/// of type boolean but expression is of type integer`. `TRUE` / `FALSE` come out as T-SQL's
/// `1` / `0`; SqlRender passes them through.
#[test]
fn postgresql_boolean_literals_stay_boolean() {
    let out = to(
        TargetDialect::PostgreSql,
        "INSERT INTO #temp (person_id, booleans) VALUES (1, TRUE), (2, FALSE);",
    );
    assert!(out.contains("(1, TRUE), (2, FALSE)"), "{out}");
    parses_as(&out, "postgresql");
}

/// DatabaseConnector test-dataHash.R "Compute data hash (postgresql)": `parse error in
/// statement 1: … Expected End, got String ('0') near [0 THEN float8 '0' …]`. The
/// PostgreSQL-only query of `bulkHashPostgreSql` (R/DataHash.R), abbreviated.
#[test]
fn postgresql_native_casts_are_accepted() {
    let out = to(
        TargetDialect::PostgreSql,
        "SELECT relname AS table_name,
           (CASE
             WHEN c.reltuples < 0 THEN NULL
             WHEN c.relpages = 0 THEN float8 '0'
             ELSE c.reltuples / c.relpages
            END
           * (pg_catalog.pg_relation_size(c.oid)
           / pg_catalog.current_setting('block_size')::int)
           )::bigint AS row_count
         FROM pg_catalog.pg_class c
         WHERE c.relkind IN('r', 't', 'f', 'p');",
    );
    parses_as(&out, "postgresql");
}

/// DataQualityDashboard test-executeDqChecks.R "Execute observation period overlap check",
/// on SQLite: `NOT NULL constraint failed: observation_period.observation_period_start_date`.
/// The test's own SQLite `strftime('%s', '2020-01-01')` comes out as
/// `STRFTIME('2020-01-01', '%s')`, which is NULL.
#[test]
fn sqlite_native_strftime_keeps_argument_order() {
    let out = to(
        TargetDialect::Sqlite,
        "INSERT INTO observation_period (observation_period_id, observation_period_start_date) \
         VALUES (999999, strftime('%s', '2020-01-01'));",
    );
    // As written (SqlRender passes it through, case included).
    assert!(out.contains("strftime('%s', '2020-01-01')"), "{out}");
}

/// FeatureExtraction test-PostcoordConcepts.R "Postcoordinated concepts on Eunomia", on
/// SQLite: no covariates (no SQL error). In MeasObsValueAsConcept.sql the covariate id is
/// computed with `/`, so polyglot's SQLite division pass (`cast_division_to_real`) runs
/// `annotate_types` over the statement, which overwrites the `inferred_type` tag that marks
/// a `+` as a string concatenation. The window `DATEADD(DAY, 0, d)` then comes out as
/// `DATETIME(d, 'unixepoch', (0) + ' days')`, which SQLite evaluates to NULL, so no
/// measurement falls in the window. The same loss turns every SqlRender `'a' + b`, `CONCAT`
/// and date-cast `||` into `+` in a statement with a division (e.g. DQD's
/// `1.0*num_violated_rows/denominator.num_rows` checks).
#[test]
fn sqlite_concatenation_survives_division() {
    let out = to(
        TargetDialect::Sqlite,
        "SELECT CAST(measurement_concept_id * 2654435769 / 4096 AS BIGINT) & 1048575 AS h \
         FROM main.measurement \
         WHERE measurement_date <= DATEADD(DAY, 0, cohort_start_date)",
    );
    assert!(out.contains("(0) || ' days'"), "{out}");
    assert!(!out.contains("+ ' days'"), "{out}");

    let out = to(
        TargetDialect::Sqlite,
        "SELECT 'x' + b AS s, CONCAT(b, 'y') AS t, a / 2 AS r FROM t",
    );
    assert!(out.contains("'x' || b"), "{out}");
    assert!(out.contains("b || 'y'"), "{out}");
}

/// DatabaseConnector test-insertTable.R "Insert data (postgresql)": the `value` column is
/// `float4` where `float8` is expected. insertTable creates the table with a T-SQL `FLOAT`
/// column (`FLOAT(53)`, an 8-byte double), which came out as PostgreSQL's 4-byte `REAL`.
#[test]
fn postgresql_float_column_is_double_precision() {
    let out = to(
        TargetDialect::PostgreSql,
        "CREATE TABLE #temp (some_date DATE, some_datetime DATETIME2, person_id INT, \
         value FLOAT, id VARCHAR(255), big_ints BIGINT, booleans BOOLEAN);",
    );
    assert!(out.contains("value DOUBLE PRECISION"), "{out}");
    assert!(!out.to_ascii_uppercase().contains("REAL"), "{out}");
    parses_as(&out, "postgresql");
}

/// DataQualityDashboard test-executeDqChecks.R "Execute observation period overlap check",
/// on SQLite: wrong `num_denominator_rows` and `pct_violated_rows` (no SQL error). The
/// denominator of table_observation_period_overlap.sql, `COUNT_BIG(DISTINCT
/// cdmTable.person_id)`, came out as `COUNT(cdmTable.person_id)`.
#[test]
fn sqlite_count_big_keeps_distinct() {
    let out = to(
        TargetDialect::Sqlite,
        "SELECT COUNT_BIG(DISTINCT cdmTable.person_id) AS num_rows \
         FROM main.observation_period cdmTable",
    );
    assert!(out.contains("COUNT(DISTINCT cdmTable.person_id)"), "{out}");
    parses_as(&out, "sqlite");
}

/// The same loss on any target: every aggregate written with `DISTINCT` keeps it, whatever
/// it is renamed to (SqlRender keeps it everywhere).
#[test]
fn renamed_aggregates_keep_distinct_on_every_target() {
    let calls = [
        "COUNT_BIG(DISTINCT x)",
        "COUNT(DISTINCT x)",
        "STDEV(DISTINCT x)",
        "VAR(DISTINCT x)",
        "SUM(DISTINCT x)",
        "AVG(DISTINCT x)",
        "MIN(DISTINCT x)",
        "MAX(DISTINCT x)",
    ];
    let mut lost = Vec::new();
    for t in supported_dialects() {
        for call in calls {
            let out = to(*t, &format!("SELECT {call} AS v FROM t;"));
            if !out.to_ascii_uppercase().contains("DISTINCT") {
                lost.push(format!("{}: {call} => {out}", t.name()));
            }
        }
    }
    assert!(lost.is_empty(), "DISTINCT lost:\n{}", lost.join("\n"));
}
