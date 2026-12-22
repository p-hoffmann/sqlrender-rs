//! What the DuckDB to HANA translation's rulings rest on, asserted against the engines
//! themselves (the probes are in `tests/probes.rs`):
//!
//! - [`hana_behaviour`] (needs `HANA_TEST_URL`, an `hdbsql://` or `hdbsqls://` URL; runs in the
//!   `db-exec` workflow's `hana` job): HANA's behaviour that rulings rest on. With
//!   `DUCKDB_TO_HANA_SUMMARY` set, its findings are appended to that file.
//! - [`duckdb_does_not_compare_temporal_text_with_a_timestamp`] and
//!   [`duckdb_reads_select_list_aliases`]: the bundled DuckDB (the probes' truth).
//! - `top_level_order_by_*`: the check that a translation's top-level `ORDER BY` is compared
//!   (`common::probe::runner::top_level_order_by`).

mod common;

use common::probe::cells::exact;
use common::probe::exec_duckdb::DuckDb;
use common::probe::exec_hana::{hana_connect, hana_error};
use common::probe::format::Topology;
use common::probe::runner::{top_level_order_by, Unconnected};
use common::probe::{seed_for, Executor};
use hdbconnect::HdbValue;
use sqlrender_core::engine::Engine;
use std::fmt::Write as _;

#[test]
fn top_level_order_by_ignores_nested_and_quoted() {
    assert!(top_level_order_by(r#"SELECT "x" FROM "t" ORDER BY "x""#));
    assert!(!top_level_order_by(
        r#"SELECT RANK() OVER (ORDER BY "x") FROM "t""#
    ));
    assert!(!top_level_order_by(
        r#"SELECT 'ORDER BY' AS "ORDER BY" FROM (SELECT 1 FROM "t" ORDER BY 1 LIMIT 1) AS "s""#
    ));
}

#[test]
fn top_level_order_by_takes_any_whitespace() {
    assert!(top_level_order_by(
        "SELECT \"x\" FROM \"t\" ORDER\nBY \"x\""
    ));
    assert!(top_level_order_by(
        "SELECT \"x\" FROM \"t\" ORDER\tBY \"x\""
    ));
    assert!(top_level_order_by(
        "SELECT \"x\" FROM \"t\"\norder \r\n\t by \"x\""
    ));
    assert!(top_level_order_by(
        "SELECT \"x\" FROM \"t\" ORDER BY\n\"x\""
    ));
    assert!(!top_level_order_by("SELECT \"x\" FROM \"t\" ORDERBY \"x\""));
    assert!(!top_level_order_by("SELECT x_order BY_x FROM \"t\""));
    assert!(!top_level_order_by("SELECT \"x\" FROM \"t\" ORDER BYTES"));
    assert!(!top_level_order_by(
        "SELECT RANK() OVER (ORDER\n BY \"x\") FROM \"t\""
    ));
}

/// trex reads HANA `DATE`, `SECONDDATE` and `TIMESTAMP` columns as `VARCHAR` text. A
/// `TIMESTAMP` literal compared with such a column (the corpus's inlined `time` parameter,
/// `d >= CAST(CAST('2000-01-01 00:00:00' AS TIMESTAMP) AS DATE)`) is not converted by DuckDB:
/// it fails to bind. There is no DuckDB result for a pushdown to equal, so the translation keeps
/// declining the `TIMESTAMP` literal (probes `timestamp-literal-*`).
#[test]
fn duckdb_does_not_compare_temporal_text_with_a_timestamp() {
    let mut duck = DuckDb::open().unwrap_or_else(|e| panic!("DuckDB: {e}"));
    duck.seed(&seed_for(Engine::DuckDb))
        .unwrap_or_else(|e| panic!("{e}"));
    duck.source_view(Topology::TrexHanaScan, &Unconnected(Engine::Hana))
        .unwrap_or_else(|e| panic!("{e}"));
    for sql in [
        "SELECT id FROM h.probe.events WHERE ts >= CAST('2000-01-01 00:00:00' AS TIMESTAMP)",
        "SELECT id FROM h.probe.events WHERE ts >= TIMESTAMP '2000-01-01 00:00:00'",
        "SELECT id FROM h.probe.events WHERE d >= CAST(CAST('2000-01-01 00:00:00' AS TIMESTAMP) AS DATE)",
        "SELECT id FROM h.probe.events WHERE d >= DATE '2000-01-01'",
    ] {
        match duck.query(sql, &[]) {
            Ok(rows) => panic!("{sql}: DuckDB returned {} rows", rows.rows.len()),
            Err(e) => assert!(
                e.contains("Binder Error") && e.contains("VARCHAR"),
                "{sql}: {e}"
            ),
        }
    }
}

/// How the bundled DuckDB (the truth of the probes) reads a name of `ORDER BY`, `GROUP BY` and
/// `HAVING` that is a select-list alias, as `duckdb_to_hana.rs` ("Select-list aliases")
/// translates it; the probes `alias-*` check the translation against it on HANA. A change here
/// changes that section.
#[test]
fn duckdb_reads_select_list_aliases() {
    let duck = duckdb::Connection::open_in_memory().unwrap();
    duck.execute_batch(
        "CREATE TABLE t (a INTEGER, b INTEGER); \
         INSERT INTO t VALUES (1, 10), (2, 10), (3, 20);",
    )
    .unwrap();
    // Column `i` of each row, in order.
    let column = |sql: &str, i: usize| -> Vec<i64> {
        let mut stmt = duck.prepare(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
        stmt.query_map([], |r| r.get::<_, i64>(i))
            .and_then(|rows| rows.collect())
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
    };
    let cases: [(&str, &str, usize, &[i64]); 10] = [
        (
            "a bare ORDER BY name: the alias before the column",
            "SELECT -a AS b FROM t ORDER BY b",
            0,
            &[-3, -2, -1],
        ),
        (
            "the name in an ORDER BY expression: the column",
            "SELECT -a AS b FROM t ORDER BY b + 0, a",
            0,
            &[-1, -2, -3],
        ),
        (
            "a bare GROUP BY name: the column before the alias",
            "SELECT b * 0 AS b, count(*) AS n FROM t GROUP BY b ORDER BY n",
            1,
            &[1, 2],
        ),
        (
            "a bare GROUP BY name no table has: the alias",
            "SELECT a * 0 AS z, count(*) AS n FROM t GROUP BY z",
            1,
            &[3],
        ),
        (
            "HAVING: a grouped column before the alias",
            "SELECT b * 0 AS b, count(*) AS n FROM t GROUP BY b HAVING b > 15",
            1,
            &[1],
        ),
        (
            "HAVING: the alias where the column is not grouped",
            "SELECT b AS a, count(*) AS n FROM t GROUP BY b HAVING a > 15",
            1,
            &[1],
        ),
        (
            "a bare ORDER BY name in a derived table with LIMIT: the alias",
            "SELECT x.a FROM (SELECT -a AS a FROM t ORDER BY a LIMIT 2) AS x ORDER BY x.a",
            0,
            &[-3, -2],
        ),
        (
            "a parenthesised ORDER BY name: as the bare name, the alias",
            "SELECT -a AS a FROM t ORDER BY (a)",
            0,
            &[-3, -2, -1],
        ),
        (
            "ORDER BY a name of * and of an alias: the alias",
            "SELECT *, -a AS a FROM t ORDER BY a",
            2,
            &[-3, -2, -1],
        ),
        (
            "no ORDER BY over a derived table with one: its order (see \"Inner order\")",
            "SELECT x.v FROM (SELECT -a AS v FROM t ORDER BY v) AS x WHERE x.v < 0",
            0,
            &[-3, -2, -1],
        ),
    ];
    for (what, sql, i, expected) in cases {
        assert_eq!(column(sql, i), expected, "{what}: {sql}");
    }
    let Err(err) = duck.prepare("SELECT a * 0 AS b, count(*) FROM t GROUP BY b") else {
        panic!("a bare GROUP BY name that is a column: the column, so a is not grouped");
    };
    assert!(err.to_string().contains("GROUP BY"), "{err}");
}

/// The schema of [`hana_behaviour`], apart from the probes' (the tests run in parallel).
const FINDINGS_SCHEMA: &str = "PROBE_FINDINGS";

/// Long DECIMAL(38,20) values (more than 17 significant digits) for [`hana_behaviour`].
const LONG_DECIMALS: &[&str] = &[
    "1.23456789012345678901",
    "0.10000000000000000001",
    "0.33333333333333333333",
    "0.66666666666666666667",
    "-3.14159265358979323846",
    "2.71828182845904523536",
    "123456789012345678.9",
    "999999999999999999.99999999999999999999",
    "0.00000000000000000001",
    "9007199254740993.00000000000000000001",
    "1.00000000000000011102",
    "1.00000000000000011103",
    "-0.12345678901234567890",
    "42.42424242424242424242",
];

/// The value of the documented example (`duckdb_to_hana.rs`, "Errors") among [`LONG_DECIMALS`]:
/// `9007199254740992` by HANA's `CAST(… AS DOUBLE)`, `9007199254740994` by hdbconnect (trex's
/// scan).
const DECIMAL_EXAMPLE: &str = "9007199254740993.00000000000000000001";

/// A `DECIMAL(38,20)` value of [`LONG_DECIMALS`] as HANA's `CAST(… AS DOUBLE)`, hdbconnect's
/// DECIMAL to f64 (trex's scan), DuckDB's own `CAST(DECIMAL(38,20) AS DOUBLE)`, and a correctly
/// rounded parse of its text give it.
struct DecimalAsDouble {
    text: String,
    hana_cast: f64,
    hdbconnect: f64,
    duckdb_cast: f64,
    correctly_rounded: f64,
}

/// Texts that UTF-8 (code point) order and UTF-16 code unit order sort differently: U+E000 to
/// U+FFFF against characters past U+FFFF (the probe seed's `texts` holds them too).
const TEXT_ORDER: [&str; 4] = ["\u{FF5E}", "\u{1F600}", "\u{E000}z", "\u{10000}z"];

/// What [`hana_behaviour`] asserts.
struct Behaviour {
    /// The length of `A || B`, two NVARCHAR(5000) of 3000 characters.
    concat_chars: usize,
    /// The length of `REPLACE(A, 'a', 'aaaa')`, an NVARCHAR(5000) of 3000 `a`.
    replace_chars: usize,
    /// [`TEXT_ORDER`] in HANA's `ORDER BY` of an `NVARCHAR` column.
    hana_text_order: Vec<String>,
    /// [`TEXT_ORDER`] in DuckDB's `ORDER BY` of a `VARCHAR` column.
    duckdb_text_order: Vec<String>,
    decimals: Vec<DecimalAsDouble>,
}

/// HANA's behaviour that rulings rest on, asserted: a change fails the test, so the ruling is
/// looked at again.
///
/// - Ruling N: HANA's `CAST(DECIMAL AS DOUBLE)` is not hdbconnect's DECIMAL to f64, which trex's
///   scan uses: they differ on at least one of [`LONG_DECIMALS`], on [`DECIMAL_EXAMPLE`] as
///   documented, where hdbconnect is correctly rounded. So a `DECIMAL` that reaches an output
///   column unchanged is returned uncast, for trex's scan to convert.
/// - Text order (I2): HANA orders `NVARCHAR` by UTF-16 code units, DuckDB `VARCHAR` by code
///   points, so they sort [`TEXT_ORDER`] differently, and the translation never orders text
///   (`sortable` in `duckdb_to_hana.rs`). Should HANA ever order as DuckDB does, text ordering
///   can be pushed down again.
/// - Ruling O: `||` and `REPLACE` with results past 5000 characters, from `NVARCHAR(5000)`
///   columns, neither fail nor truncate on HANA: the whole string comes back. Both stay declined
///   until trex's handling of such values is checked; a change here changes that question.
///
/// Every step must succeed; the schema is dropped either way.
#[test]
#[ignore = "needs HANA_TEST_URL; run with --include-ignored"]
fn hana_behaviour() {
    let hana = hana_connect();
    let found = hana_findings(&hana);
    let _ = hana.statement(format!("DROP SCHEMA {FINDINGS_SCHEMA} CASCADE"));
    let found = found.unwrap_or_else(|e| panic!("HANA behaviour: {e}"));

    let mut out = String::from("## HANA behaviour (asserted)\n\n");
    let _ = writeln!(
        out,
        "- `A || B`, two NVARCHAR(5000) of 3000 characters: {} characters",
        found.concat_chars
    );
    let _ = writeln!(
        out,
        "- `REPLACE(A, 'a', 'aaaa')`, NVARCHAR(5000) of 3000 characters: {} characters",
        found.replace_chars
    );
    let escaped = |v: &[String]| -> Vec<String> {
        v.iter().map(|t| t.escape_unicode().to_string()).collect()
    };
    let _ = writeln!(
        out,
        "- `ORDER BY` of text: HANA {:?}, DuckDB {:?}",
        escaped(&found.hana_text_order),
        escaped(&found.duckdb_text_order)
    );
    let differ: Vec<&DecimalAsDouble> = found
        .decimals
        .iter()
        .filter(|d| d.hana_cast.to_bits() != d.hdbconnect.to_bits())
        .collect();
    let _ = writeln!(
        out,
        "- `CAST(DECIMAL(38,20) AS DOUBLE)` on HANA differs from hdbconnect's DECIMAL to f64 on \
         {} of {} values",
        differ.len(),
        found.decimals.len()
    );
    for d in &found.decimals {
        let _ = writeln!(
            out,
            "  - {}: HANA CAST {:?}, hdbconnect {:?}, DuckDB CAST {:?}, correctly rounded {:?}",
            d.text, d.hana_cast, d.hdbconnect, d.duckdb_cast, d.correctly_rounded
        );
    }
    println!("{out}");
    if let Ok(path) = std::env::var("DUCKDB_TO_HANA_SUMMARY") {
        use std::io::Write as _;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap_or_else(|e| panic!("{path}: {e}"));
        f.write_all(out.as_bytes()).unwrap();
        f.write_all(b"\n").unwrap();
    }

    assert_eq!(
        found.duckdb_text_order,
        ["\u{E000}z", "\u{FF5E}", "\u{10000}z", "\u{1F600}"],
        "DuckDB's text order (code points)"
    );
    assert_eq!(
        found.hana_text_order,
        ["\u{10000}z", "\u{1F600}", "\u{E000}z", "\u{FF5E}"],
        "HANA's text order (UTF-16 code units): if HANA orders as DuckDB, text order may be \
         pushed down again"
    );
    assert_eq!(
        found.concat_chars, 6000,
        "Ruling O: `||` past 5000 characters"
    );
    assert_eq!(
        found.replace_chars, 12000,
        "Ruling O: REPLACE past 5000 characters"
    );
    assert_eq!(found.decimals.len(), LONG_DECIMALS.len());
    assert!(
        !differ.is_empty(),
        "Ruling N: HANA's CAST(DECIMAL AS DOUBLE) now equals hdbconnect's on every value"
    );
    let example = found
        .decimals
        .iter()
        .find(|d| d.text == DECIMAL_EXAMPLE)
        .unwrap_or_else(|| panic!("{DECIMAL_EXAMPLE} not read back"));
    let two_53 = 2f64.powi(53);
    assert_eq!(
        (example.hana_cast.to_bits(), example.hdbconnect.to_bits()),
        (two_53.to_bits(), (two_53 + 2.0).to_bits()),
        "Ruling N: the documented example (HANA {:?}, hdbconnect {:?})",
        example.hana_cast,
        example.hdbconnect
    );
    assert_eq!(
        example.hdbconnect.to_bits(),
        example.correctly_rounded.to_bits(),
        "hdbconnect's DECIMAL to f64 is correctly rounded on the documented example"
    );
}

/// The length in characters of the one value of HANA `sql`.
fn hana_text_length(hana: &hdbconnect::Connection, sql: &str) -> Result<usize, String> {
    let rs = hana
        .query(sql)
        .map_err(|e| format!("{sql}: {}", hana_error(&e)))?;
    let mut row = match rs.into_iter().next() {
        Some(Ok(row)) => row,
        Some(Err(e)) => return Err(format!("{sql}: {}", hana_error(&e))),
        None => return Err(format!("{sql}: no row")),
    };
    match row.next_value() {
        Some(HdbValue::STRING(s)) => Ok(s.chars().count()),
        other => Err(format!("{sql}: {other:?}, not a string")),
    }
}

/// The values [`hana_behaviour`] asserts; an error stops it.
fn hana_findings(hana: &hdbconnect::Connection) -> Result<Behaviour, String> {
    let run = |sql: &str| -> Result<(), String> {
        hana.statement(sql)
            .map(|_| ())
            .map_err(|e| format!("{}: {sql:.80}", hana_error(&e)))
    };
    let _ = hana.statement(format!("DROP SCHEMA {FINDINGS_SCHEMA} CASCADE"));
    run(&format!("CREATE SCHEMA {FINDINGS_SCHEMA}"))?;
    run(&format!("SET SCHEMA {FINDINGS_SCHEMA}"))?;

    run("CREATE COLUMN TABLE LONGTEXT (A NVARCHAR(5000), B NVARCHAR(5000))")?;
    run(&format!(
        "INSERT INTO LONGTEXT VALUES ('{}', '{}')",
        "a".repeat(3000),
        "b".repeat(3000)
    ))?;
    let concat_chars = hana_text_length(hana, "SELECT A || B FROM LONGTEXT")?;
    let replace_chars = hana_text_length(hana, "SELECT REPLACE(A, 'a', 'aaaa') FROM LONGTEXT")?;

    run("CREATE COLUMN TABLE TEXTORDER (S NVARCHAR(10))")?;
    for t in TEXT_ORDER {
        run(&format!("INSERT INTO TEXTORDER VALUES ('{t}')"))?;
    }
    let rs = hana
        .query("SELECT S FROM TEXTORDER ORDER BY S")
        .map_err(|e| hana_error(&e))?;
    let mut hana_text_order = Vec::new();
    for row in rs {
        let mut row = row.map_err(|e| hana_error(&e))?;
        match row.next_value() {
            Some(HdbValue::STRING(t)) => hana_text_order.push(t),
            other => return Err(format!("TEXTORDER: {other:?}")),
        }
    }
    let duck = duckdb::Connection::open_in_memory().map_err(|e| e.to_string())?;
    let values: Vec<String> = TEXT_ORDER.iter().map(|t| format!("('{t}')")).collect();
    let mut stmt = duck
        .prepare(&format!(
            "SELECT s FROM (VALUES {}) AS v(s) ORDER BY s",
            values.join(", ")
        ))
        .map_err(|e| e.to_string())?;
    let duckdb_text_order: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .and_then(|rows| rows.collect())
        .map_err(|e| e.to_string())?;
    drop(stmt);

    run("CREATE COLUMN TABLE DECS (ID INTEGER, X DECIMAL(38,20))")?;
    for (i, x) in LONG_DECIMALS.iter().enumerate() {
        run(&format!("INSERT INTO DECS VALUES ({i}, {x})"))?;
    }
    let rs = hana
        .query("SELECT X, CAST(X AS DOUBLE) FROM DECS ORDER BY ID")
        .map_err(|e| hana_error(&e))?;
    let mut decimals = Vec::new();
    for row in rs {
        let mut row = row.map_err(|e| hana_error(&e))?;
        let (Some(x), Some(cast)) = (row.next_value(), row.next_value()) else {
            return Err("DECS: two columns expected".to_string());
        };
        let (HdbValue::DECIMAL(d), HdbValue::DOUBLE(hana_cast)) = (&x, &cast) else {
            return Err(format!("DECS: {x:?}, {cast:?}"));
        };
        let text = d.to_plain_string();
        let correctly_rounded: f64 = text.parse().map_err(|e| format!("{text}: {e}"))?;
        let hdbconnect: f64 = x.clone().try_into().map_err(|e| hana_error(&e))?;
        let duckdb_cast: f64 = duck
            .query_row(
                &format!("SELECT CAST(CAST('{text}' AS DECIMAL(38,20)) AS DOUBLE)"),
                [],
                |r| r.get(0),
            )
            .map_err(|e| format!("DuckDB CAST of {text}: {e}"))?;
        decimals.push(DecimalAsDouble {
            text: exact(&text),
            hana_cast: *hana_cast,
            hdbconnect,
            duckdb_cast,
            correctly_rounded,
        });
    }
    Ok(Behaviour {
        concat_chars,
        replace_chars,
        hana_text_order,
        duckdb_text_order,
        decimals,
    })
}
