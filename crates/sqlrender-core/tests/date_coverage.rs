//! Every T-SQL date construct on every supported target (see `date_guard` in the crate): each
//! `DATEADD` / `DATEDIFF` / `DATEDIFF_BIG` / `DATEPART` with every SQL Server date part and
//! abbreviation, and `CONVERT` with every style polyglot formats (plus some it does not), is
//! either translated to the output pinned in [`EXPECTED`], rejected as listed in [`REJECTED`],
//! or kept exactly as written (it then fails when run; on bigquery, which writes keywords in
//! lower case, up to the case of `select` and `from`). Nothing else may reach the output.
//!
//! The rows of [`EXPECTED`] are SqlRender's rules for the target (redshift: its date part
//! spellings and `CAST(n as int)`; snowflake: `DATEADD` / `DATEDIFF` with `m`, `qq`, `ww`, `n`,
//! `ss`, `mcs` spelled out; spark: `DATEADD` / `DATEDIFF` with `d`, `dd` (and `DATEADD` with
//! `m`, `mm`, `yy`, `yyyy`) spelled out, `DATEPART` as `DATE_PART('<part>', …)` for the parts
//! Spark reads with T-SQL's meaning, `CONVERT(VARCHAR, d, 112)` as `d`; bigquery: `DATEADD` /
//! `DATEDIFF` with the year, month and day words and abbreviations and `hour`, `minute`,
//! `second`, `DATEPART` with `year`, `month`, `day`; hive: `DATEADD` / `DATEDIFF` with the
//! year, month and day words and abbreviations, `DATEPART` with `year`, `month`, `day` as
//! `year(d)` / `month(d)` / `day(d)`; impala: `DATEADD` / `DATEDIFF` with the year, month and
//! day words and abbreviations, `DATEPART` with `year`, `month`, `day`, each date read through
//! SqlRender's `CAST(@a AS DATE)` rule; netezza: `DATEADD` / `DATEDIFF` with the year, month
//! and day words and abbreviations, `DATEPART` with `year`, `month`, `day`,
//! `CONVERT(VARCHAR, d, 112)`; oracle, postgresql, duckdb, sqlite: the
//! year, month, day, hour, minute and second rules), `CONVERT` formats checked against the target's format
//! grammar (date-only styles 101–105, 110 and SqlRender's 112), or, for Oracle's
//! `DATEDIFF(hour | minute | second)`, SqlRender 1.20.0's rule (OHDSI/SqlRender PR #414,
//! SQL Server's boundary count, checked on Oracle against SQL Server in
//! `fixtures/exec/datediff_time_units.sql`), also for the abbreviations, which SqlRender keeps
//! as written.
//!
//! `DATE_COVERAGE_DUMP=<file>` writes every input and output to `<file>` (to review a change).

use sqlrender_core::{supported_dialects, translate, TranslateOptions};

/// SQL Server's date parts and their abbreviations.
const PARTS: &[&str] = &[
    "year",
    "yy",
    "yyyy",
    "quarter",
    "qq",
    "q",
    "month",
    "mm",
    "m",
    "dayofyear",
    "dy",
    "y",
    "day",
    "dd",
    "d",
    "week",
    "wk",
    "ww",
    "weekday",
    "dw",
    "w",
    "hour",
    "hh",
    "minute",
    "mi",
    "n",
    "second",
    "ss",
    "s",
    "millisecond",
    "ms",
    "microsecond",
    "mcs",
    "nanosecond",
    "ns",
    "tzoffset",
    "tz",
    "iso_week",
    "isowk",
    "isoww",
];

/// The date calls, with `{}` for the date part.
const DATE_CALLS: &[&str] = &[
    "SELECT DATEADD({}, 1, d) FROM t",
    "SELECT DATEDIFF({}, a, b) FROM t",
    "SELECT DATEDIFF_BIG({}, a, b) FROM t",
    "SELECT DATEPART({}, d) FROM t",
];

/// Every style the polyglot fork formats (101–105, 108, 110, 112, 20/120, 21/121, 126, 127)
/// and some it does not (0, 1, 23, 111).
const STYLES: &[&str] = &[
    "0", "1", "20", "21", "23", "101", "102", "103", "104", "105", "108", "110", "111", "112",
    "120", "121", "126", "127",
];

/// The `CONVERT` calls, with `{}` for the style.
const CONVERT_CALLS: &[&str] = &[
    "SELECT CONVERT(VARCHAR, d, {}) FROM t",
    "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
    "SELECT CONVERT(DATE, x, {}) FROM t",
    "SELECT CONVERT(DATETIME, x, {}) FROM t",
];

/// `call` with each of `args` on each of `targets` gives `out` (unused in [`REJECTED`]).
struct Row {
    targets: &'static [&'static str],
    call: &'static str,
    args: &'static [&'static str],
    out: &'static str,
}

fn matching<'a>(rows: &'a [Row], target: &str, call: &str, arg: &str) -> Vec<(usize, &'a Row)> {
    rows.iter()
        .enumerate()
        .filter(|(_, r)| r.targets.contains(&target) && r.call == call && r.args.contains(&arg))
        .collect()
}

/// `sql` as written on `target`: bigquery writes keywords in lower case (SqlRender's
/// `bigQueryLowerCase`), here `select` and `from`.
fn as_written(target: &str, sql: &str) -> String {
    if target == "bigquery" {
        sql.replace("SELECT ", "select ")
            .replace(" FROM ", " from ")
    } else {
        sql.to_string()
    }
}

#[test]
fn every_date_construct_is_pinned_or_as_written() {
    let opts = TranslateOptions::new().with_session_id("abcdefgh".to_string());
    let cases = DATE_CALLS
        .iter()
        .flat_map(|c| PARTS.iter().map(move |p| (*c, *p)))
        .chain(
            CONVERT_CALLS
                .iter()
                .flat_map(|c| STYLES.iter().map(move |s| (*c, *s))),
        )
        .collect::<Vec<_>>();
    let mut used_expected = vec![false; EXPECTED.len()];
    let mut used_rejected = vec![false; REJECTED.len()];
    let mut problems = Vec::new();
    let mut dump = String::new();
    let mut checked = 0;
    for target in supported_dialects() {
        let name = target.name();
        for (call, arg) in &cases {
            let sql = call.replace("{}", arg);
            let got = translate(&sql, *target, &opts);
            dump.push_str(&format!("{name}\t{sql}\t{got:?}\n"));
            let expected = matching(EXPECTED, name, call, arg);
            let rejected = matching(REJECTED, name, call, arg);
            checked += 1;
            match (expected.as_slice(), rejected.as_slice(), &got) {
                ([(i, row)], [], Ok(out)) if out == row.out => used_expected[*i] = true,
                ([], [(i, _)], Err(_)) => used_rejected[*i] = true,
                ([], [], Ok(out)) if *out == as_written(name, &sql) => {}
                ([], [], _) => problems.push(format!(
                    "{name}: {sql}\n  neither pinned nor as written: {got:?}"
                )),
                _ => problems.push(format!(
                    "{name}: {sql}\n  got {got:?}, table: {:?} / rejected: {}",
                    expected.iter().map(|(_, r)| r.out).collect::<Vec<_>>(),
                    rejected.len()
                )),
            }
        }
    }
    if let Some(path) = std::env::var_os("DATE_COVERAGE_DUMP") {
        std::fs::write(path, dump).unwrap();
    }
    for (i, used) in used_expected.iter().enumerate() {
        if !used {
            problems.push(format!(
                "EXPECTED row {i} matches nothing: {}",
                EXPECTED[i].call
            ));
        }
    }
    for (i, used) in used_rejected.iter().enumerate() {
        if !used {
            problems.push(format!(
                "REJECTED row {i} matches nothing: {}",
                REJECTED[i].call
            ));
        }
    }
    assert!(checked > 2000, "{checked}");
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// SqlRender's impala text for `CAST(x AS DATE)`.
macro_rules! impala_date {
    ($($x:tt)+) => {
        concat!(
            "CASE TYPEOF(",
            $($x)+,
            ") WHEN 'TIMESTAMP' THEN CAST(",
            $($x)+,
            " AS TIMESTAMP) ELSE TO_UTC_TIMESTAMP(CONCAT_WS('-', SUBSTR(CAST(",
            $($x)+,
            " AS STRING), 1, 4), SUBSTR(CAST(",
            $($x)+,
            " AS STRING), 5, 2), SUBSTR(CAST(",
            $($x)+,
            " AS STRING), 7, 2)), 'UTC') END"
        )
    };
}

const EXPECTED: &[Row] = &[
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["101"],
        out: "SELECT CAST(STRFTIME(d, '%m/%d/%Y') AS VARCHAR(10)) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["102"],
        out: "SELECT CAST(STRFTIME(d, '%Y.%m.%d') AS VARCHAR(10)) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["103"],
        out: "SELECT CAST(STRFTIME(d, '%d/%m/%Y') AS VARCHAR(10)) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["104"],
        out: "SELECT CAST(STRFTIME(d, '%d.%m.%Y') AS VARCHAR(10)) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["105"],
        out: "SELECT CAST(STRFTIME(d, '%d-%m-%Y') AS VARCHAR(10)) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["110"],
        out: "SELECT CAST(STRFTIME(d, '%m-%d-%Y') AS VARCHAR(10)) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["112"],
        out: "SELECT CAST(STRFTIME(d, '%Y%m%d') AS VARCHAR(10)) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["101"],
        out: "SELECT CAST(TO_CHAR(d, 'MM/DD/YYYY') AS VARCHAR2(10)) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["102"],
        out: "SELECT CAST(TO_CHAR(d, 'YYYY.MM.DD') AS VARCHAR2(10)) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["103"],
        out: "SELECT CAST(TO_CHAR(d, 'DD/MM/YYYY') AS VARCHAR2(10)) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["104"],
        out: "SELECT CAST(TO_CHAR(d, 'DD.MM.YYYY') AS VARCHAR2(10)) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["105"],
        out: "SELECT CAST(TO_CHAR(d, 'DD-MM-YYYY') AS VARCHAR2(10)) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["110"],
        out: "SELECT CAST(TO_CHAR(d, 'MM-DD-YYYY') AS VARCHAR2(10)) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["112"],
        out: "SELECT CAST(TO_CHAR(d, 'YYYYMMDD') AS VARCHAR2(10)) FROM t",
    },
    Row {
        targets: &["postgresql", "redshift"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["101"],
        out: "SELECT CAST(TO_CHAR(d, 'MM/DD/YYYY') AS VARCHAR(10)) FROM t",
    },
    Row {
        targets: &["postgresql", "redshift"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["102"],
        out: "SELECT CAST(TO_CHAR(d, 'YYYY.MM.DD') AS VARCHAR(10)) FROM t",
    },
    Row {
        targets: &["postgresql", "redshift"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["103"],
        out: "SELECT CAST(TO_CHAR(d, 'DD/MM/YYYY') AS VARCHAR(10)) FROM t",
    },
    Row {
        targets: &["postgresql", "redshift"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["104"],
        out: "SELECT CAST(TO_CHAR(d, 'DD.MM.YYYY') AS VARCHAR(10)) FROM t",
    },
    Row {
        targets: &["postgresql", "redshift"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["105"],
        out: "SELECT CAST(TO_CHAR(d, 'DD-MM-YYYY') AS VARCHAR(10)) FROM t",
    },
    Row {
        targets: &["postgresql", "redshift"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["110"],
        out: "SELECT CAST(TO_CHAR(d, 'MM-DD-YYYY') AS VARCHAR(10)) FROM t",
    },
    Row {
        targets: &["postgresql", "redshift"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["112"],
        out: "SELECT CAST(TO_CHAR(d, 'YYYYMMDD') AS VARCHAR(10)) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["101"],
        out: "SELECT CAST(TO_CHAR(d, 'mm/DD/yyyy') AS VARCHAR(10)) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["102"],
        out: "SELECT CAST(TO_CHAR(d, 'yyyy.mm.DD') AS VARCHAR(10)) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["103"],
        out: "SELECT CAST(TO_CHAR(d, 'DD/mm/yyyy') AS VARCHAR(10)) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["104"],
        out: "SELECT CAST(TO_CHAR(d, 'DD.mm.yyyy') AS VARCHAR(10)) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["105"],
        out: "SELECT CAST(TO_CHAR(d, 'DD-mm-yyyy') AS VARCHAR(10)) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["110"],
        out: "SELECT CAST(TO_CHAR(d, 'mm-DD-yyyy') AS VARCHAR(10)) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT CONVERT(NVARCHAR(10), d, {}) FROM t",
        args: &["112"],
        out: "SELECT CAST(TO_CHAR(d, 'yyyymmDD') AS VARCHAR(10)) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["101"],
        out: "SELECT CAST(STRFTIME(d, '%m/%d/%Y') AS VARCHAR(30)) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["102"],
        out: "SELECT CAST(STRFTIME(d, '%Y.%m.%d') AS VARCHAR(30)) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["103"],
        out: "SELECT CAST(STRFTIME(d, '%d/%m/%Y') AS VARCHAR(30)) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["104"],
        out: "SELECT CAST(STRFTIME(d, '%d.%m.%Y') AS VARCHAR(30)) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["105"],
        out: "SELECT CAST(STRFTIME(d, '%d-%m-%Y') AS VARCHAR(30)) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["110"],
        out: "SELECT CAST(STRFTIME(d, '%m-%d-%Y') AS VARCHAR(30)) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["112"],
        out: "SELECT STRFTIME(d, '%Y%m%d') FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["101"],
        out: "SELECT CAST(TO_CHAR(d, 'MM/DD/YYYY') AS VARCHAR2(30)) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["102"],
        out: "SELECT CAST(TO_CHAR(d, 'YYYY.MM.DD') AS VARCHAR2(30)) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["103"],
        out: "SELECT CAST(TO_CHAR(d, 'DD/MM/YYYY') AS VARCHAR2(30)) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["104"],
        out: "SELECT CAST(TO_CHAR(d, 'DD.MM.YYYY') AS VARCHAR2(30)) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["105"],
        out: "SELECT CAST(TO_CHAR(d, 'DD-MM-YYYY') AS VARCHAR2(30)) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["110"],
        out: "SELECT CAST(TO_CHAR(d, 'MM-DD-YYYY') AS VARCHAR2(30)) FROM t",
    },
    Row {
        targets: &["postgresql", "redshift"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["101"],
        out: "SELECT CAST(TO_CHAR(d, 'MM/DD/YYYY') AS VARCHAR(30)) FROM t",
    },
    Row {
        targets: &["postgresql", "redshift"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["102"],
        out: "SELECT CAST(TO_CHAR(d, 'YYYY.MM.DD') AS VARCHAR(30)) FROM t",
    },
    Row {
        targets: &["postgresql", "redshift"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["103"],
        out: "SELECT CAST(TO_CHAR(d, 'DD/MM/YYYY') AS VARCHAR(30)) FROM t",
    },
    Row {
        targets: &["postgresql", "redshift"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["104"],
        out: "SELECT CAST(TO_CHAR(d, 'DD.MM.YYYY') AS VARCHAR(30)) FROM t",
    },
    Row {
        targets: &["postgresql", "redshift"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["105"],
        out: "SELECT CAST(TO_CHAR(d, 'DD-MM-YYYY') AS VARCHAR(30)) FROM t",
    },
    Row {
        targets: &["postgresql", "redshift"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["110"],
        out: "SELECT CAST(TO_CHAR(d, 'MM-DD-YYYY') AS VARCHAR(30)) FROM t",
    },
    Row {
        targets: &["postgresql", "redshift", "snowflake", "oracle"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["112"],
        out: "SELECT TO_CHAR(d, 'YYYYMMDD') FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["101"],
        out: "SELECT CAST(TO_CHAR(d, 'mm/DD/yyyy') AS VARCHAR(30)) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["102"],
        out: "SELECT CAST(TO_CHAR(d, 'yyyy.mm.DD') AS VARCHAR(30)) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["103"],
        out: "SELECT CAST(TO_CHAR(d, 'DD/mm/yyyy') AS VARCHAR(30)) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["104"],
        out: "SELECT CAST(TO_CHAR(d, 'DD.mm.yyyy') AS VARCHAR(30)) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["105"],
        out: "SELECT CAST(TO_CHAR(d, 'DD-mm-yyyy') AS VARCHAR(30)) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["110"],
        out: "SELECT CAST(TO_CHAR(d, 'mm-DD-yyyy') AS VARCHAR(30)) FROM t",
    },
    Row {
        targets: &["sqlite"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["112"],
        out: "SELECT CAST(STRFTIME('%Y%m%d', d) AS REAL) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["year", "yy", "yyyy"],
        out: "SELECT (d + TO_YEARS(CAST(1 AS INTEGER))) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["month", "mm", "m"],
        out: "SELECT (d + TO_MONTHS(CAST(1 AS INTEGER))) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["day", "dd", "d"],
        out: "SELECT (d + TO_DAYS(CAST(1 AS INTEGER))) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["hour", "hh"],
        out: "SELECT (d + TO_HOURS(CAST(1 AS INTEGER))) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["minute", "mi", "n"],
        out: "SELECT (d + TO_MINUTES(CAST(1 AS INTEGER))) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["second", "ss", "s"],
        out: "SELECT (d + TO_SECONDS(CAST(1 AS INTEGER))) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["year", "yy", "yyyy"],
        out: "SELECT ADD_MONTHS(d, 12 * 1) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["month", "mm", "m"],
        out: "SELECT ADD_MONTHS(d, 1) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["day", "dd", "d"],
        out: "SELECT (d + NUMTODSINTERVAL(1, 'day')) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["hour", "hh"],
        out: "SELECT (d + NUMTODSINTERVAL(1, 'hour')) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["minute", "mi", "n"],
        out: "SELECT (d + NUMTODSINTERVAL(1, 'minute')) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["second", "ss", "s"],
        out: "SELECT (d + NUMTODSINTERVAL(1, 'second')) FROM t",
    },
    Row {
        targets: &["postgresql"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["year", "yy", "yyyy"],
        out: "SELECT (d + 1 * INTERVAL '1 year') FROM t",
    },
    Row {
        targets: &["postgresql"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["month", "mm", "m"],
        out: "SELECT (d + 1 * INTERVAL '1 month') FROM t",
    },
    Row {
        targets: &["postgresql"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["day", "dd", "d"],
        out: "SELECT (d + 1 * INTERVAL '1 day') FROM t",
    },
    Row {
        targets: &["postgresql"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["hour", "hh"],
        out: "SELECT (d + 1 * INTERVAL '1 hour') FROM t",
    },
    Row {
        targets: &["postgresql"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["minute", "mi", "n"],
        out: "SELECT (d + 1 * INTERVAL '1 minute') FROM t",
    },
    Row {
        targets: &["postgresql"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["second", "ss", "s"],
        out: "SELECT (d + 1 * INTERVAL '1 second') FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["year", "yy", "yyyy"],
        out: "SELECT DATEADD(year, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["quarter", "qq", "q"],
        out: "SELECT DATEADD(quarter, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["month", "mm", "m"],
        out: "SELECT DATEADD(month, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["dayofyear"],
        out: "SELECT DATEADD(dayofyear, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["dy"],
        out: "SELECT DATEADD(dy, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["day", "dd"],
        out: "SELECT DATEADD(day, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["d"],
        out: "SELECT DATEADD(d, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["week", "wk", "ww"],
        out: "SELECT DATEADD(week, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["weekday"],
        out: "SELECT DATEADD(weekday, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["dw"],
        out: "SELECT DATEADD(dw, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["hour", "hh"],
        out: "SELECT DATEADD(hour, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["minute", "mi", "n"],
        out: "SELECT DATEADD(minute, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["second", "ss"],
        out: "SELECT DATEADD(second, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["s"],
        out: "SELECT DATEADD(s, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["millisecond"],
        out: "SELECT DATEADD(millisecond, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["ms"],
        out: "SELECT DATEADD(ms, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["microsecond", "mcs"],
        out: "SELECT DATEADD(microsecond, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["nanosecond"],
        out: "SELECT DATEADD(nanosecond, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["ns"],
        out: "SELECT DATEADD(ns, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["tzoffset"],
        out: "SELECT DATEADD(tzoffset, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["tz"],
        out: "SELECT DATEADD(tz, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["iso_week"],
        out: "SELECT DATEADD(iso_week, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["isowk"],
        out: "SELECT DATEADD(isowk, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["isoww"],
        out: "SELECT DATEADD(isoww, CAST(1 as int), d) FROM t",
    },
    Row {
        targets: &["sqlite"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["year", "yy", "yyyy"],
        out: "SELECT CAST(STRFTIME('%s', DATETIME(d, 'unixepoch', (1) || ' years')) AS REAL) FROM t",
    },
    Row {
        targets: &["sqlite"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["month", "mm", "m"],
        out: "SELECT CAST(STRFTIME('%s', DATETIME(d, 'unixepoch', (1) || ' months')) AS REAL) FROM t",
    },
    Row {
        targets: &["sqlite"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["day", "dd", "d"],
        out: "SELECT CAST(STRFTIME('%s', DATETIME(d, 'unixepoch', (1) || ' days')) AS REAL) FROM t",
    },
    Row {
        targets: &["sqlite"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["hour", "hh"],
        out: "SELECT CAST(STRFTIME('%s', DATETIME(d, 'unixepoch', (1) || ' hours')) AS REAL) FROM t",
    },
    Row {
        targets: &["sqlite"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["minute", "mi", "n"],
        out: "SELECT CAST(STRFTIME('%s', DATETIME(d, 'unixepoch', (1) || ' minutes')) AS REAL) FROM t",
    },
    Row {
        targets: &["sqlite"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["second", "ss", "s"],
        out: "SELECT CAST(STRFTIME('%s', DATETIME(d, 'unixepoch', (1) || ' seconds')) AS REAL) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["hour", "hh"],
        out: "SELECT DATE_DIFF('hour', CAST(a AS TIMESTAMP), CAST(b AS TIMESTAMP)) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["minute", "mi", "n"],
        out: "SELECT DATE_DIFF('minute', CAST(a AS TIMESTAMP), CAST(b AS TIMESTAMP)) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["second", "ss", "s"],
        out: "SELECT DATE_DIFF('second', CAST(a AS TIMESTAMP), CAST(b AS TIMESTAMP)) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb", "postgresql"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["month", "mm", "m"],
        out: "SELECT (EXTRACT(YEAR FROM age(CAST(b AS DATE), CAST(a AS DATE))) * 12 + EXTRACT(MONTH FROM age(CAST(b AS DATE), CAST(a AS DATE)))) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb", "postgresql"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["day", "dd", "d"],
        out: "SELECT (CAST(b AS DATE) - CAST(a AS DATE)) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb", "postgresql", "oracle"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["year", "yy", "yyyy"],
        out: "SELECT (EXTRACT(YEAR FROM CAST(b AS DATE)) - EXTRACT(YEAR FROM CAST(a AS DATE))) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["month", "mm", "m"],
        out: "SELECT MONTHS_BETWEEN(CAST(b AS DATE), CAST(a AS DATE)) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["day", "dd", "d"],
        out: "SELECT CEIL(CAST(b AS DATE) - CAST(a AS DATE)) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["hour", "hh"],
        out: "SELECT ROUND((TRUNC(CAST(b AS DATE), 'HH24') - TRUNC(CAST(a AS DATE), 'HH24')) * 24) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["minute", "mi", "n"],
        out: "SELECT ROUND((TRUNC(CAST(b AS DATE), 'MI') - TRUNC(CAST(a AS DATE), 'MI')) * 1440) FROM t",
    },
    Row {
        targets: &["oracle"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["second", "ss", "s"],
        out: "SELECT ROUND((CAST(b AS DATE) - CAST(a AS DATE)) * 86400) FROM t",
    },
    Row {
        targets: &["postgresql"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["hour", "hh"],
        out: "SELECT (EXTRACT(EPOCH FROM (b - a)) / 3600) FROM t",
    },
    Row {
        targets: &["postgresql"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["minute", "mi", "n"],
        out: "SELECT (EXTRACT(EPOCH FROM (b - a)) / 60) FROM t",
    },
    Row {
        targets: &["postgresql"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["second", "ss", "s"],
        out: "SELECT EXTRACT(EPOCH FROM (b - a)) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["yy", "yyyy"],
        out: "SELECT DATEDIFF(year, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["qq", "q"],
        out: "SELECT DATEDIFF(quarter, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["mm", "m"],
        out: "SELECT DATEDIFF(month, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["dd"],
        out: "SELECT DATEDIFF(day, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["wk", "ww"],
        out: "SELECT DATEDIFF(week, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["hh"],
        out: "SELECT DATEDIFF(hour, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["mi", "n"],
        out: "SELECT DATEDIFF(minute, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["ss"],
        out: "SELECT DATEDIFF(second, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["mcs"],
        out: "SELECT DATEDIFF(microsecond, a, b) FROM t",
    },
    Row {
        targets: &["sqlite"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["year", "yy", "yyyy"],
        out: "SELECT (STRFTIME('%Y', b, 'unixepoch') - STRFTIME('%Y', a, 'unixepoch')) FROM t",
    },
    Row {
        targets: &["sqlite"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["month", "mm", "m"],
        out: "SELECT ((STRFTIME('%Y', b, 'unixepoch') * 12 + STRFTIME('%m', b, 'unixepoch')) - (STRFTIME('%Y', a, 'unixepoch') * 12 + STRFTIME('%m', a, 'unixepoch')) + (CASE WHEN STRFTIME('%d', b, 'unixepoch') >= STRFTIME('%d', a, 'unixepoch') THEN 0 ELSE -1 END)) FROM t",
    },
    Row {
        targets: &["sqlite"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["day", "dd", "d"],
        out: "SELECT (JULIANDAY(b, 'unixepoch') - JULIANDAY(a, 'unixepoch')) FROM t",
    },
    Row {
        targets: &["sqlite"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["hour", "hh"],
        out: "SELECT ((STRFTIME('%s', STRFTIME('%Y-%m-%d %H:00:00', b, 'unixepoch')) - STRFTIME('%s', STRFTIME('%Y-%m-%d %H:00:00', a, 'unixepoch'))) / 3600) FROM t",
    },
    Row {
        targets: &["sqlite"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["minute", "mi", "n"],
        out: "SELECT ((STRFTIME('%s', STRFTIME('%Y-%m-%d %H:%M:00', b, 'unixepoch')) - STRFTIME('%s', STRFTIME('%Y-%m-%d %H:%M:00', a, 'unixepoch'))) / 60) FROM t",
    },
    Row {
        targets: &["sqlite"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["second", "ss", "s"],
        out: "SELECT (STRFTIME('%s', b, 'unixepoch') - STRFTIME('%s', a, 'unixepoch')) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["year", "yy", "yyyy"],
        out: "SELECT DATEDIFF(year, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["quarter", "qq", "q"],
        out: "SELECT DATEDIFF(quarter, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["month", "mm", "m"],
        out: "SELECT DATEDIFF(month, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["dayofyear"],
        out: "SELECT DATEDIFF(dayofyear, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["dy"],
        out: "SELECT DATEDIFF(dy, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["day", "dd"],
        out: "SELECT DATEDIFF(day, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["d"],
        out: "SELECT DATEDIFF(d, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["week", "wk", "ww"],
        out: "SELECT DATEDIFF(week, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["weekday"],
        out: "SELECT DATEDIFF(weekday, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["dw"],
        out: "SELECT DATEDIFF(dw, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["hour", "hh"],
        out: "SELECT DATEDIFF(hour, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["minute", "mi", "n"],
        out: "SELECT DATEDIFF(minute, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["second", "ss"],
        out: "SELECT DATEDIFF(second, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["s"],
        out: "SELECT DATEDIFF(s, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["millisecond"],
        out: "SELECT DATEDIFF(millisecond, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["ms"],
        out: "SELECT DATEDIFF(ms, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["microsecond", "mcs"],
        out: "SELECT DATEDIFF(microsecond, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["nanosecond"],
        out: "SELECT DATEDIFF(nanosecond, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["ns"],
        out: "SELECT DATEDIFF(ns, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["tzoffset"],
        out: "SELECT DATEDIFF(tzoffset, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["tz"],
        out: "SELECT DATEDIFF(tz, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["iso_week"],
        out: "SELECT DATEDIFF(iso_week, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["isowk"],
        out: "SELECT DATEDIFF(isowk, a, b) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["isoww"],
        out: "SELECT DATEDIFF(isoww, a, b) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["year", "yy", "yyyy"],
        out: "SELECT YEAR(CAST(d AS DATE)) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["month", "mm", "m"],
        out: "SELECT MONTH(CAST(d AS DATE)) FROM t",
    },
    Row {
        targets: &["duckdb", "trexdb"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["day", "dd", "d"],
        out: "SELECT DAY(CAST(d AS DATE)) FROM t",
    },
    Row {
        targets: &["postgresql", "oracle"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["m"],
        out: "SELECT EXTRACT(MONTH FROM d) FROM t",
    },
    Row {
        targets: &["postgresql", "snowflake", "oracle"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["year", "yy", "yyyy"],
        out: "SELECT EXTRACT(YEAR FROM d) FROM t",
    },
    Row {
        targets: &["postgresql", "snowflake", "oracle"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["month", "mm"],
        out: "SELECT EXTRACT(MONTH FROM d) FROM t",
    },
    Row {
        targets: &["postgresql", "snowflake", "oracle"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["day", "dd", "d"],
        out: "SELECT EXTRACT(DAY FROM d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["yy", "yyyy"],
        out: "SELECT DATEPART(year, d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["qq", "q"],
        out: "SELECT DATEPART(quarter, d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["mm", "m"],
        out: "SELECT DATEPART(month, d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["dd"],
        out: "SELECT DATEPART(day, d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["wk", "ww"],
        out: "SELECT DATEPART(week, d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["hh"],
        out: "SELECT DATEPART(hour, d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["mi", "n"],
        out: "SELECT DATEPART(minute, d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["ss"],
        out: "SELECT DATEPART(second, d) FROM t",
    },
    Row {
        targets: &["redshift"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["mcs"],
        out: "SELECT DATEPART(microsecond, d) FROM t",
    },
    Row {
        targets: &["sqlite"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["year", "yy", "yyyy"],
        out: "SELECT CAST(STRFTIME('%Y', d, 'unixepoch') AS INT) FROM t",
    },
    Row {
        targets: &["sqlite"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["month", "mm", "m"],
        out: "SELECT CAST(STRFTIME('%m', d, 'unixepoch') AS INT) FROM t",
    },
    Row {
        targets: &["sqlite"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["day", "dd", "d"],
        out: "SELECT CAST(STRFTIME('%d', d, 'unixepoch') AS INT) FROM t",
    },
    // SqlRender's Snowflake rules spell out these abbreviations (Snowflake has none of them;
    // its `m` is the minute).
    Row {
        targets: &["snowflake"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["m"],
        out: "SELECT DATEADD(month, 1, d) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["qq"],
        out: "SELECT DATEADD(quarter, 1, d) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["ww"],
        out: "SELECT DATEADD(week, 1, d) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["n"],
        out: "SELECT DATEADD(minute, 1, d) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["ss"],
        out: "SELECT DATEADD(second, 1, d) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["mcs"],
        out: "SELECT DATEADD(microsecond, 1, d) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["m"],
        out: "SELECT DATEDIFF(month, a, b) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["qq"],
        out: "SELECT DATEDIFF(quarter, a, b) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["ww"],
        out: "SELECT DATEDIFF(week, a, b) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["n"],
        out: "SELECT DATEDIFF(minute, a, b) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["ss"],
        out: "SELECT DATEDIFF(second, a, b) FROM t",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["mcs"],
        out: "SELECT DATEDIFF(microsecond, a, b) FROM t",
    },
    // SqlRender's spark rules: `DATEADD` spells out `d`, `dd`, `m`, `mm`, `yy`, `yyyy` (the
    // other parts stay as written, Spark's `DATEADD` takes T-SQL's full names), `DATEDIFF`
    // spells out `d` and `dd`, and `DATEPART` is `DATE_PART('<part>', …)`, here only for the
    // words Spark's `DATE_PART` reads with T-SQL's meaning.
    Row {
        targets: &["spark"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["d", "dd"],
        out: "SELECT DATEADD(day, 1, d) FROM t",
    },
    Row {
        targets: &["spark"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["m", "mm"],
        out: "SELECT DATEADD(month, 1, d) FROM t",
    },
    Row {
        targets: &["spark"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["yy", "yyyy"],
        out: "SELECT DATEADD(year, 1, d) FROM t",
    },
    Row {
        targets: &["spark"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["d", "dd"],
        out: "SELECT datediff(day, a, b) FROM t",
    },
    Row {
        targets: &["spark"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["year"],
        out: "SELECT DATE_PART('year', d) FROM t",
    },
    Row {
        targets: &["spark"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["quarter"],
        out: "SELECT DATE_PART('quarter', d) FROM t",
    },
    Row {
        targets: &["spark"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["month"],
        out: "SELECT DATE_PART('month', d) FROM t",
    },
    Row {
        targets: &["spark"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["day"],
        out: "SELECT DATE_PART('day', d) FROM t",
    },
    Row {
        targets: &["spark"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["d"],
        out: "SELECT DATE_PART('d', d) FROM t",
    },
    Row {
        targets: &["spark"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["hour"],
        out: "SELECT DATE_PART('hour', d) FROM t",
    },
    Row {
        targets: &["spark"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["minute"],
        out: "SELECT DATE_PART('minute', d) FROM t",
    },
    Row {
        targets: &["spark"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["second"],
        out: "SELECT DATE_PART('second', d) FROM t",
    },
    Row {
        targets: &["spark"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["s"],
        out: "SELECT DATE_PART('s', d) FROM t",
    },
    Row {
        targets: &["spark"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["112"],
        out: "SELECT d FROM t",
    },
    // SqlRender's bigquery rules (recorded through SqlRender 1.20.0): `DATEADD` / `DATEDIFF`
    // with the year, month and day words and their abbreviations, and with `hour`, `minute`,
    // `second`; `DATEPART` with `year`, `month`, `day`. A date argument goes through SqlRender's
    // `IF(SAFE_CAST(… AS DATE) IS NULL, PARSE_DATE('%Y%m%d', …), …)` where its rule writes one.
    Row {
        targets: &["bigquery"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["year", "yy", "yyyy"],
        out: "select DATE_ADD(d, INTERVAL 1 YEAR) from t",
    },
    Row {
        targets: &["bigquery"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["month", "mm", "m"],
        out: "select DATE_ADD(IF(SAFE_CAST(d  AS DATE) IS NULL,PARSE_DATE('%Y%m%d', cast(d  AS STRING)),SAFE_CAST(d  AS DATE)), INTERVAL 1 MONTH) from t",
    },
    Row {
        targets: &["bigquery"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["day", "dd", "d"],
        out: "select DATE_ADD(IF(SAFE_CAST(d  AS DATE) IS NULL,PARSE_DATE('%Y%m%d', cast(d  AS STRING)),SAFE_CAST(d  AS DATE)), INTERVAL 1 DAY) from t",
    },
    Row {
        targets: &["bigquery"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["hour"],
        out: "select DATETIME_ADD(CAST(d AS DATETIME), INTERVAL 1 HOUR) from t",
    },
    Row {
        targets: &["bigquery"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["minute"],
        out: "select DATETIME_ADD(CAST(d AS DATETIME), INTERVAL 1 MINUTE) from t",
    },
    Row {
        targets: &["bigquery"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["second"],
        out: "select DATETIME_ADD(CAST(d AS DATETIME), INTERVAL 1 SECOND) from t",
    },
    Row {
        targets: &["bigquery"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["year", "yy", "yyyy"],
        out: "select (EXTRACT(YEAR from IF(SAFE_CAST(b  AS DATE) IS NULL,PARSE_DATE('%Y%m%d', cast(b  AS STRING)),SAFE_CAST(b  AS DATE))) - EXTRACT(YEAR from IF(SAFE_CAST(a  AS DATE) IS NULL,PARSE_DATE('%Y%m%d', cast(a  AS STRING)),SAFE_CAST(a  AS DATE)))) from t",
    },
    Row {
        targets: &["bigquery"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["month", "mm", "m"],
        out: "select ((12 * EXTRACT(YEAR FROM IF(SAFE_CAST(b  AS DATE) IS NULL,PARSE_DATE('%Y%m%d', cast(b  AS STRING)),SAFE_CAST(b  AS DATE))) + EXTRACT(MONTH FROM IF(SAFE_CAST(b  AS DATE) IS NULL,PARSE_DATE('%Y%m%d', cast(b  AS STRING)),SAFE_CAST(b  AS DATE)))) - (12 * EXTRACT(YEAR FROM IF(SAFE_CAST(a  AS DATE) IS NULL,PARSE_DATE('%Y%m%d', cast(a  AS STRING)),SAFE_CAST(a  AS DATE))) + EXTRACT(MONTH FROM IF(SAFE_CAST(a  AS DATE) IS NULL,PARSE_DATE('%Y%m%d', cast(a  AS STRING)),SAFE_CAST(a  AS DATE)))) + IF(EXTRACT(DAY FROM IF(SAFE_CAST(b  AS DATE) IS NULL,PARSE_DATE('%Y%m%d', cast(b  AS STRING)),SAFE_CAST(b  AS DATE))) >= EXTRACT(DAY FROM IF(SAFE_CAST(a  AS DATE) IS NULL,PARSE_DATE('%Y%m%d', cast(a  AS STRING)),SAFE_CAST(a  AS DATE))), 0, -1)) from t",
    },
    Row {
        targets: &["bigquery"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["day", "dd", "d"],
        out: "select DATE_DIFF(IF(SAFE_CAST(b  AS DATE) IS NULL,PARSE_DATE('%Y%m%d', cast(b  AS STRING)),SAFE_CAST(b  AS DATE)), IF(SAFE_CAST(a  AS DATE) IS NULL,PARSE_DATE('%Y%m%d', cast(a  AS STRING)),SAFE_CAST(a  AS DATE)), DAY) from t",
    },
    Row {
        targets: &["bigquery"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["hour"],
        out: "select DATETIME_DIFF(DATETIME_TRUNC(CAST(b AS DATETIME), HOUR), DATETIME_TRUNC(CAST(a AS DATETIME), HOUR), HOUR) from t",
    },
    Row {
        targets: &["bigquery"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["minute"],
        out: "select DATETIME_DIFF(DATETIME_TRUNC(CAST(b AS DATETIME), MINUTE), DATETIME_TRUNC(CAST(a AS DATETIME), MINUTE), MINUTE) from t",
    },
    Row {
        targets: &["bigquery"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["second"],
        out: "select DATETIME_DIFF(DATETIME_TRUNC(CAST(b AS DATETIME), SECOND), DATETIME_TRUNC(CAST(a AS DATETIME), SECOND), SECOND) from t",
    },
    Row {
        targets: &["bigquery"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["year"],
        out: "select EXTRACT(YEAR FROM d) from t",
    },
    Row {
        targets: &["bigquery"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["month"],
        out: "select EXTRACT(MONTH FROM d) from t",
    },
    Row {
        targets: &["bigquery"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["day"],
        out: "select EXTRACT(DAY FROM d) from t",
    },
    // SqlRender's hive rules (recorded through SqlRender 1.20.0): `DATEADD` / `DATEDIFF` with
    // the year, month and day words and their abbreviations. `DATEPART` with `year`, `month`,
    // `day` keeps its date (SqlRender's rows write the current date's part instead; see
    // `transforms::hive`).
    Row {
        targets: &["hive"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["year", "yy", "yyyy"],
        out: "SELECT CAST(ADD_MONTHS(CAST(d AS TIMESTAMP), 12 * 1) AS TIMESTAMP) FROM t",
    },
    Row {
        targets: &["hive"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["month", "mm", "m"],
        out: "SELECT CAST(ADD_MONTHS(CAST(d AS TIMESTAMP), 1) AS TIMESTAMP) FROM t",
    },
    Row {
        targets: &["hive"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["day", "dd", "d"],
        out: "SELECT DATE_ADD(CAST(d AS TIMESTAMP), 1) FROM t",
    },
    Row {
        targets: &["hive"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["year", "yy", "yyyy"],
        out: "SELECT (YEAR(CAST(b AS TIMESTAMP)) - YEAR(CAST(a AS TIMESTAMP))) FROM t",
    },
    Row {
        targets: &["hive"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["month", "mm", "m"],
        out: "SELECT CAST(MONTHS_BETWEEN(CAST(b AS TIMESTAMP), CAST(a AS TIMESTAMP)) AS INT) FROM t",
    },
    Row {
        targets: &["hive"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["day", "dd", "d"],
        out: "SELECT day(CAST(b AS TIMESTAMP) - CAST(a AS TIMESTAMP)) FROM t",
    },
    Row {
        targets: &["hive"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["year"],
        out: "SELECT year(d) FROM t",
    },
    Row {
        targets: &["hive"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["month"],
        out: "SELECT month(d) FROM t",
    },
    Row {
        targets: &["hive"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["day"],
        out: "SELECT day(d) FROM t",
    },
    // SqlRender's impala rules (recorded through SqlRender 1.20.0, the patterns fixtures
    // `impala:539`–`impala:565`): `DATEADD` / `DATEDIFF` with the year, month and day words and
    // their abbreviations, `DATEPART` with `year`, `month`, `day`; each date is read through
    // SqlRender's `CAST(@a AS DATE)` row ([`impala_date!`]), the years of `DATEDIFF(year, …)`
    // twice (its `YEAR(@date)` row wraps the `YEAR(CAST(… AS DATE))` its `DATEDIFF` rows write).
    Row {
        targets: &["impala"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["year", "yy", "yyyy"],
        out: concat!("SELECT ADD_MONTHS(", impala_date!("d"), ", 12 * 1) FROM t"),
    },
    Row {
        targets: &["impala"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["month", "mm", "m"],
        out: concat!("SELECT ADD_MONTHS(", impala_date!("d"), ", 1) FROM t"),
    },
    Row {
        targets: &["impala"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["day", "dd", "d"],
        out: concat!("SELECT DATE_ADD(", impala_date!("d"), ", 1) FROM t"),
    },
    Row {
        targets: &["impala"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["year", "yy", "yyyy"],
        out: concat!(
            "SELECT (YEAR(",
            impala_date!(impala_date!("b")),
            ") - YEAR(",
            impala_date!(impala_date!("a")),
            ")) FROM t"
        ),
    },
    Row {
        targets: &["impala"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["month", "mm", "m"],
        out: concat!(
            "SELECT INT_MONTHS_BETWEEN(",
            impala_date!("b"),
            ", ",
            impala_date!("a"),
            ") FROM t"
        ),
    },
    Row {
        targets: &["impala"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["day", "dd", "d"],
        out: concat!(
            "SELECT DATEDIFF(",
            impala_date!("b"),
            ", ",
            impala_date!("a"),
            ") FROM t"
        ),
    },
    Row {
        targets: &["impala"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["year"],
        out: concat!("SELECT YEAR(", impala_date!("d"), ") FROM t"),
    },
    Row {
        targets: &["impala"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["month"],
        out: concat!("SELECT MONTH(", impala_date!("d"), ") FROM t"),
    },
    Row {
        targets: &["impala"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["day"],
        out: concat!("SELECT DAY(", impala_date!("d"), ") FROM t"),
    },
    // SqlRender's netezza rules (recorded through SqlRender 1.20.0, the patterns fixtures
    // `netezza:648`–`netezza:665` and `netezza:672`–`netezza:674`, `netezza:647`): `DATEADD` /
    // `DATEDIFF` with the year, month and day words and their abbreviations, `DATEPART` with
    // `year`, `month`, `day`, `CONVERT(VARCHAR, d, 112)` (a `VARCHAR` without a length).
    Row {
        targets: &["netezza"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["year", "yy", "yyyy"],
        out: "SELECT CAST((d + 1 * INTERVAL '1 year') AS DATE) FROM t",
    },
    Row {
        targets: &["netezza"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["month", "mm", "m"],
        out: "SELECT CAST((d + 1 * INTERVAL '1 month') AS DATE) FROM t",
    },
    Row {
        targets: &["netezza"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["day", "dd", "d"],
        out: "SELECT (d + 1) FROM t",
    },
    Row {
        targets: &["netezza"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["year", "yy", "yyyy"],
        out: "SELECT (DATE_PART('YEAR', CAST(b AS DATE)) - DATE_PART('YEAR', CAST(a AS DATE))) \
              FROM t",
    },
    Row {
        targets: &["netezza"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["month", "mm", "m"],
        out: "SELECT MONTHS_BETWEEN(CAST(b AS DATE), CAST(a AS DATE)) FROM t",
    },
    Row {
        targets: &["netezza"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["day", "dd", "d"],
        out: "SELECT (CAST(b AS DATE) - CAST(a AS DATE)) FROM t",
    },
    Row {
        targets: &["netezza"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["year"],
        out: "SELECT DATEPART('YEAR', d) FROM t",
    },
    Row {
        targets: &["netezza"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["month"],
        out: "SELECT DATEPART('MONTH', d) FROM t",
    },
    Row {
        targets: &["netezza"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["day"],
        out: "SELECT DATEPART('DAY', d) FROM t",
    },
    Row {
        targets: &["netezza"],
        call: "SELECT CONVERT(VARCHAR, d, {}) FROM t",
        args: &["112"],
        out: "SELECT TO_CHAR(d, 'YYYYMMDD') FROM t",
    },
];

const REJECTED: &[Row] = &[
    Row {
        targets: &["redshift", "snowflake"],
        call: "SELECT DATEADD({}, 1, d) FROM t",
        args: &["y", "w"],
        out: "",
    },
    Row {
        targets: &["redshift", "snowflake"],
        call: "SELECT DATEDIFF({}, a, b) FROM t",
        args: &["y", "w"],
        out: "",
    },
    Row {
        targets: &["redshift", "snowflake"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["y", "w"],
        out: "",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT DATEDIFF_BIG({}, a, b) FROM t",
        args: &["m"],
        out: "",
    },
    Row {
        targets: &["redshift", "snowflake"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["y", "weekday", "dw", "w"],
        out: "",
    },
    Row {
        targets: &["snowflake"],
        call: "SELECT DATEPART({}, d) FROM t",
        args: &["m"],
        out: "",
    },
];
