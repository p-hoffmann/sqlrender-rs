//! HANA scalar functions and types read through polyglot's HANA dialect: pinned output for
//! PostgreSQL and DuckDB, and an `Unsupported` error (or output the target parses) elsewhere.

use polyglot_sql::{transpile_by_name, Dialect, Error};

const VERIFIED: &[&str] = &["postgresql", "duckdb"];
const OTHER_TARGETS: &[&str] = &[
    "tsql",
    "oracle",
    "bigquery",
    "spark",
    "databricks",
    "sqlite",
    "redshift",
    "hive",
    "snowflake",
    "fabric",
];

/// HANA input, then the PostgreSQL and DuckDB output (`None`: unsupported on that target).
const CASES: &[(&str, Option<&str>, Option<&str>)] = &[
    ("SELECT ADD_DAYS(d, 7) FROM t", Some("SELECT (d + (7) * INTERVAL '1 DAY') FROM t"), Some("SELECT (d + INTERVAL (7) DAY) FROM t")),
    ("SELECT ADD_MONTHS(d, 3) FROM t", Some("SELECT (d + (3) * INTERVAL '1 MONTH') FROM t"), Some("SELECT (d + INTERVAL (3) MONTH) FROM t")),
    ("SELECT ADD_YEARS(d, 1) FROM t", Some("SELECT (d + (1) * INTERVAL '1 YEAR') FROM t"), Some("SELECT (d + INTERVAL (1) YEAR) FROM t")),
    ("SELECT ADD_SECONDS(ts, 30) FROM t", Some("SELECT (ts + (30) * INTERVAL '1 SECOND') FROM t"), Some("SELECT (ts + TO_SECONDS(CAST(30 AS DOUBLE))) FROM t")),
    ("SELECT DAYS_BETWEEN(d1, d2) FROM t", Some("SELECT (CAST(d2 AS DATE) - CAST(d1 AS DATE)) FROM t"), Some("SELECT DATE_DIFF('day', CAST(d1 AS DATE), CAST(d2 AS DATE)) FROM t")),
    ("SELECT SECONDS_BETWEEN(d1, d2) FROM t", Some("SELECT CAST(TRUNC(EXTRACT(EPOCH FROM (CAST(d2 AS TIMESTAMP) - CAST(d1 AS TIMESTAMP)))) AS BIGINT) FROM t"), Some("SELECT DATE_SUB('second', CAST(d1 AS TIMESTAMP), CAST(d2 AS TIMESTAMP)) FROM t")),
    ("SELECT MONTHS_BETWEEN(d1, d2) FROM t", Some("SELECT CAST((EXTRACT(YEAR FROM CAST(d2 AS DATE)) - EXTRACT(YEAR FROM CAST(d1 AS DATE))) * 12 + EXTRACT(MONTH FROM CAST(d2 AS DATE)) - EXTRACT(MONTH FROM CAST(d1 AS DATE)) - CASE WHEN CAST(d2 AS DATE) >= CAST(d1 AS DATE) AND EXTRACT(DAY FROM CAST(d2 AS DATE)) < EXTRACT(DAY FROM CAST(d1 AS DATE)) THEN 1 WHEN CAST(d2 AS DATE) < CAST(d1 AS DATE) AND EXTRACT(DAY FROM CAST(d2 AS DATE)) > EXTRACT(DAY FROM CAST(d1 AS DATE)) THEN -1 ELSE 0 END AS INT) FROM t"), Some("SELECT CAST((EXTRACT(YEAR FROM CAST(d2 AS DATE)) - EXTRACT(YEAR FROM CAST(d1 AS DATE))) * 12 + EXTRACT(MONTH FROM CAST(d2 AS DATE)) - EXTRACT(MONTH FROM CAST(d1 AS DATE)) - CASE WHEN CAST(d2 AS DATE) >= CAST(d1 AS DATE) AND EXTRACT(DAY FROM CAST(d2 AS DATE)) < EXTRACT(DAY FROM CAST(d1 AS DATE)) THEN 1 WHEN CAST(d2 AS DATE) < CAST(d1 AS DATE) AND EXTRACT(DAY FROM CAST(d2 AS DATE)) > EXTRACT(DAY FROM CAST(d1 AS DATE)) THEN -1 ELSE 0 END AS INT) FROM t")),
    ("SELECT YEARS_BETWEEN(d1, d2) FROM t", Some("SELECT CAST((EXTRACT(YEAR FROM CAST(d2 AS DATE)) - EXTRACT(YEAR FROM CAST(d1 AS DATE))) - CASE WHEN CAST(d2 AS DATE) >= CAST(d1 AS DATE) AND (EXTRACT(MONTH FROM CAST(d2 AS DATE)) * 100 + EXTRACT(DAY FROM CAST(d2 AS DATE))) < (EXTRACT(MONTH FROM CAST(d1 AS DATE)) * 100 + EXTRACT(DAY FROM CAST(d1 AS DATE))) THEN 1 WHEN CAST(d2 AS DATE) < CAST(d1 AS DATE) AND (EXTRACT(MONTH FROM CAST(d2 AS DATE)) * 100 + EXTRACT(DAY FROM CAST(d2 AS DATE))) > (EXTRACT(MONTH FROM CAST(d1 AS DATE)) * 100 + EXTRACT(DAY FROM CAST(d1 AS DATE))) THEN -1 ELSE 0 END AS INT) FROM t"), Some("SELECT CAST((EXTRACT(YEAR FROM CAST(d2 AS DATE)) - EXTRACT(YEAR FROM CAST(d1 AS DATE))) - CASE WHEN CAST(d2 AS DATE) >= CAST(d1 AS DATE) AND (EXTRACT(MONTH FROM CAST(d2 AS DATE)) * 100 + EXTRACT(DAY FROM CAST(d2 AS DATE))) < (EXTRACT(MONTH FROM CAST(d1 AS DATE)) * 100 + EXTRACT(DAY FROM CAST(d1 AS DATE))) THEN 1 WHEN CAST(d2 AS DATE) < CAST(d1 AS DATE) AND (EXTRACT(MONTH FROM CAST(d2 AS DATE)) * 100 + EXTRACT(DAY FROM CAST(d2 AS DATE))) > (EXTRACT(MONTH FROM CAST(d1 AS DATE)) * 100 + EXTRACT(DAY FROM CAST(d1 AS DATE))) THEN -1 ELSE 0 END AS INT) FROM t")),
    ("SELECT IFNULL(a, b) FROM t", Some("SELECT COALESCE(a, b) FROM t"), Some("SELECT COALESCE(a, b) FROM t")),
    ("SELECT TO_DATE(s) FROM t", Some("SELECT CAST(s AS DATE) FROM t"), Some("SELECT CAST(s AS DATE) FROM t")),
    ("SELECT TO_TIMESTAMP(s) FROM t", Some("SELECT CAST(s AS TIMESTAMP) FROM t"), Some("SELECT CAST(s AS TIMESTAMP) FROM t")),
    ("SELECT TO_DATE(s, 'DD.MM.YYYY') FROM t", Some("SELECT TO_DATE(s, 'DD.MM.YYYY') FROM t"), Some("SELECT CAST(STRPTIME(s, '%d.%m.%Y') AS DATE) FROM t")),
    ("SELECT TO_VARCHAR(TO_DATE(s), 'YYYY/MM/DD') FROM t", Some("SELECT TO_CHAR(CAST(s AS DATE), 'YYYY/MM/DD') FROM t"), Some("SELECT STRFTIME(CAST(s AS DATE), '%Y/%m/%d') FROM t")),
    ("SELECT TO_VARCHAR(x), TO_NVARCHAR(x), TO_NCLOB(x) FROM t", Some("SELECT CAST(x AS VARCHAR), CAST(x AS VARCHAR), CAST(x AS VARCHAR) FROM t"), Some("SELECT CAST(x AS VARCHAR), CAST(x AS VARCHAR), CAST(x AS VARCHAR) FROM t")),
    ("SELECT TO_INTEGER(s), TO_BIGINT(s), TO_INTEGER(42) FROM t", Some("SELECT CAST(TRUNC(CAST(s AS NUMERIC)) AS INT), CAST(TRUNC(CAST(s AS NUMERIC)) AS BIGINT), CAST(42 AS INT) FROM t"), Some("SELECT CAST(TRUNC(CAST(s AS DECIMAL(38, 18))) AS INT), CAST(TRUNC(CAST(s AS DECIMAL(38, 18))) AS BIGINT), CAST(42 AS INT) FROM t")),
    ("SELECT TO_DOUBLE(s) FROM t", Some("SELECT CAST(s AS DOUBLE PRECISION) FROM t"), Some("SELECT CAST(s AS DOUBLE) FROM t")),
    ("SELECT TO_DECIMAL(2.5) FROM t", Some("SELECT CAST(2.5 AS NUMERIC) FROM t"), Some("SELECT CAST(2.5 AS DECIMAL(2, 1)) FROM t")),
    ("SELECT CAST(s AS NVARCHAR) FROM t", Some("SELECT CAST(s AS VARCHAR) FROM t"), Some("SELECT CAST(s AS VARCHAR) FROM t")),
    ("SELECT CAST(s AS SECONDDATE), CAST(s AS TIMESTAMP) FROM t", Some("SELECT CAST(s AS TIMESTAMP), CAST(s AS TIMESTAMP) FROM t"), Some("SELECT CAST(s AS TIMESTAMP), CAST(s AS TIMESTAMP) FROM t")),
    ("SELECT CURRENT_UTCTIMESTAMP FROM t", Some("SELECT CAST(CURRENT_TIMESTAMP AT TIME ZONE 'UTC' AS TIMESTAMP) FROM t"), Some("SELECT CAST(CURRENT_TIMESTAMP AT TIME ZONE 'UTC' AS TIMESTAMP) FROM t")),
    ("SELECT YEAR(d), MONTH(d), DAYOFMONTH(d) FROM t", Some("SELECT CAST(EXTRACT(YEAR FROM d) AS INT), CAST(EXTRACT(MONTH FROM d) AS INT), CAST(EXTRACT(DAY FROM d) AS INT) FROM t"), Some("SELECT YEAR(d), MONTH(d), DAY(d) FROM t")),
    ("SELECT UPPER(s), LOWER(s), LENGTH(s), LEFT(s, 3) FROM t", Some("SELECT UPPER(s), LOWER(s), LENGTH(s), LEFT(s, 3) FROM t"), Some("SELECT UPPER(s), LOWER(s), LENGTH(s), LEFT(s, 3) FROM t")),
    ("SELECT ABS(x), FLOOR(x), CEIL(x), ROUND(x), ROUND(x, 2) FROM t", Some("SELECT ABS(x), FLOOR(x), CEIL(x), ROUND(x), ROUND(x, 2) FROM t"), Some("SELECT ABS(x), FLOOR(x), CEIL(x), ROUND(x), ROUND(x, 2) FROM t")),
    ("SELECT * FROM t WHERE d <= CURRENT_DATE", Some("SELECT * FROM t WHERE d <= CURRENT_DATE"), Some("SELECT * FROM t WHERE d <= CURRENT_DATE")),
    ("SELECT SUBSTR(s, 0, 3) FROM t", Some("SELECT SUBSTRING(s, 1, 3) FROM t"), Some("SELECT SUBSTRING(s, 1, 3) FROM t")),
    ("SELECT STRING_AGG(s, ',') FROM t", Some("SELECT STRING_AGG(s, ',') FROM t"), Some("SELECT STRING_AGG(s, ',') FROM t")),
    ("SELECT STRING_AGG(s, ',' ORDER BY id) FROM t", Some("SELECT STRING_AGG(s, ',' ORDER BY id) FROM t"), Some("SELECT STRING_AGG(s, ',' ORDER BY id) FROM t")),
    ("SELECT TOP 5 a FROM t", Some("SELECT a FROM t LIMIT 5"), Some("SELECT a FROM t LIMIT 5")),
    ("SELECT a FROM t LIMIT 5 OFFSET 2", Some("SELECT a FROM t LIMIT 5 OFFSET 2"), Some("SELECT a FROM t LIMIT 5 OFFSET 2")),
    ("SELECT 1 FROM DUMMY", Some("SELECT 1 FROM (SELECT 'X' AS DUMMY) AS DUMMY"), Some("SELECT 1 FROM (SELECT 'X' AS DUMMY) AS DUMMY")),
    ("SELECT CAST(s AS NVARCHAR(10)) FROM t", Some("SELECT CAST(s AS VARCHAR(10)) FROM t"), None),
    ("SELECT TO_DECIMAL(s) FROM t", Some("SELECT CAST(s AS NUMERIC) FROM t"), None),
    ("SELECT JARO_SIMILARITY(a, b), JSON_EXTRACT_STRING(j, '$.a') FROM t", None, Some("SELECT JARO_SIMILARITY(a, b), JSON_EXTRACT_STRING(j, '$.a') FROM t")),
    ("SELECT ADD_DAYS(TO_DATE(s), 1), ADD_YEARS(CURRENT_DATE, -1) FROM t", Some("SELECT CAST((CAST(s AS DATE) + (1) * INTERVAL '1 DAY') AS DATE), CAST((CURRENT_DATE + (-1) * INTERVAL '1 YEAR') AS DATE) FROM t"), Some("SELECT CAST((CAST(s AS DATE) + INTERVAL (1) DAY) AS DATE), CAST((CURRENT_DATE + INTERVAL (-1) YEAR) AS DATE) FROM t")),
    ("SELECT \"SUBSTR\"(s, 0, 3) FROM t", Some("SELECT SUBSTRING(s, 1, 3) FROM t"), Some("SELECT SUBSTRING(s, 1, 3) FROM t")),
    ("CREATE TABLE t (s NVARCHAR(10))", Some("CREATE TABLE t (s VARCHAR(10))"), Some("CREATE TABLE t (s VARCHAR)")),
];

/// HANA-only names that must not reach a target.
const HANA_ONLY: &[&str] = &[
    "ADD_DAYS",
    "ADD_MONTHS",
    "ADD_YEARS",
    "ADD_SECONDS",
    "_BETWEEN",
    "IFNULL",
    "TO_NVARCHAR",
    "TO_NCLOB",
    "TO_INTEGER",
    "TO_BIGINT",
    "TO_DOUBLE",
    "TO_DECIMAL",
    "DAYOFMONTH",
    "CURRENT_UTC",
    "SECONDDATE",
    "NVARCHAR",
];

/// No verified mapping on any target.
const UNSUPPORTED: &[&str] = &[
    "SELECT \"my_udf\"(a) FROM t",
    "SELECT \"WEEKDAY\"(d) FROM t",
    "SELECT demo.f(a) FROM t",
    "SELECT x::DATE FROM t",
    "SELECT x[-36:] FROM t",
    "SELECT TO_VARCHAR(TO_TIMESTAMP(s)) FROM t",
    "SELECT TO_NVARCHAR(ADD_SECONDS(d, 1)) FROM t",
    "SELECT MY_UDF(a) FROM t",
    "SELECT ADD_MONTHS_LAST(d, 1) FROM t",
    "SELECT SYSUUID FROM DUMMY",
    "SELECT TO_TIMESTAMP(s, 'YYYY-MM-DD HH24:MI:SS') FROM t",
    "SELECT TO_VARCHAR(x, 'YYYY-MM-DD') FROM t",
    "SELECT SUBSTR(s, -2, 2) FROM t",
    "SELECT TO_INTEGER(s, 1) FROM t",
];

fn hana_to(sql: &str, target: &str) -> Result<String, Error> {
    transpile_by_name(sql, "hana", target).map(|statements| statements.join(";\n"))
}

fn assert_unsupported(sql: &str, target: &str, result: Result<String, Error>) {
    match result {
        Err(Error::Unsupported { .. }) => {}
        other => panic!("{sql} -> {target}: expected Unsupported, got {other:?}"),
    }
}

#[test]
fn verified_targets_pin_the_mapping() {
    let mut failures = Vec::new();
    for (sql, postgres, duckdb) in CASES {
        for (target, expected) in VERIFIED.iter().zip([postgres, duckdb]) {
            let result = hana_to(sql, target);
            match (*expected, &result) {
                (Some(expected), Ok(actual))
                    if actual == expected
                        && Dialect::get_by_name(target).unwrap().parse(actual).is_ok() => {}
                (None, Err(Error::Unsupported { .. })) => {}
                _ => failures.push(format!(
                    "{sql} -> {target}\n  expected: {expected:?}\n  actual:   {result:?}"
                )),
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn other_targets_fail_or_parse() {
    for (sql, _, _) in CASES {
        for target in OTHER_TARGETS {
            match hana_to(sql, target) {
                Err(Error::Unsupported { .. }) => {}
                Ok(output) => {
                    let upper = output.to_ascii_uppercase();
                    for name in HANA_ONLY {
                        assert!(!upper.contains(name), "{sql} -> {target}: {output}");
                    }
                    let dialect = Dialect::get_by_name(target).unwrap();
                    assert!(
                        dialect.parse(&output).is_ok(),
                        "{sql} -> {target}: {output} does not parse"
                    );
                }
                Err(e) => panic!("{sql} -> {target}: {e}"),
            }
        }
    }
}

#[test]
fn unmapped_constructs_stay_unsupported() {
    for sql in UNSUPPORTED {
        for target in VERIFIED.iter().chain(OTHER_TARGETS) {
            assert_unsupported(sql, target, hana_to(sql, target));
        }
    }
}

/// DAYS_BETWEEN(a, b) is b - a; MONTHS_BETWEEN counts completed months by day of month, with
/// the same SQL on PostgreSQL and DuckDB.
#[test]
fn date_difference_semantics() {
    for (sql, postgres, duckdb) in [
        (
            "SELECT DAYS_BETWEEN(a, b) FROM t",
            "SELECT (CAST(b AS DATE) - CAST(a AS DATE)) FROM t",
            "SELECT DATE_DIFF('day', CAST(a AS DATE), CAST(b AS DATE)) FROM t",
        ),
        (
            "SELECT MONTHS_BETWEEN(a, b) FROM t",
            "SELECT CAST((EXTRACT(YEAR FROM CAST(b AS DATE)) - EXTRACT(YEAR FROM CAST(a AS DATE))) * 12 + EXTRACT(MONTH FROM CAST(b AS DATE)) - EXTRACT(MONTH FROM CAST(a AS DATE)) - CASE WHEN CAST(b AS DATE) >= CAST(a AS DATE) AND EXTRACT(DAY FROM CAST(b AS DATE)) < EXTRACT(DAY FROM CAST(a AS DATE)) THEN 1 WHEN CAST(b AS DATE) < CAST(a AS DATE) AND EXTRACT(DAY FROM CAST(b AS DATE)) > EXTRACT(DAY FROM CAST(a AS DATE)) THEN -1 ELSE 0 END AS INT) FROM t",
            "SELECT CAST((EXTRACT(YEAR FROM CAST(b AS DATE)) - EXTRACT(YEAR FROM CAST(a AS DATE))) * 12 + EXTRACT(MONTH FROM CAST(b AS DATE)) - EXTRACT(MONTH FROM CAST(a AS DATE)) - CASE WHEN CAST(b AS DATE) >= CAST(a AS DATE) AND EXTRACT(DAY FROM CAST(b AS DATE)) < EXTRACT(DAY FROM CAST(a AS DATE)) THEN 1 WHEN CAST(b AS DATE) < CAST(a AS DATE) AND EXTRACT(DAY FROM CAST(b AS DATE)) > EXTRACT(DAY FROM CAST(a AS DATE)) THEN -1 ELSE 0 END AS INT) FROM t",
        ),
    ] {
        assert_eq!(hana_to(sql, "postgresql").unwrap(), postgres);
        assert_eq!(hana_to(sql, "duckdb").unwrap(), duckdb);
    }
}
