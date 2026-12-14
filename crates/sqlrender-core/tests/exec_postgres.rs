mod common;
use common::exec::{assert_result, load_script, normalise_cell, prepare};
use common::hana::{
    check_probe, hana_to, hana_translate, probe_translation, probes, Probe, ProbeOutcome, Step,
    DATE_DIFFERENCES, DATE_TYPED, FUNCTIONS, PREDICATES, REGEX_FLAG_I,
};
use postgres::{Client, NoTls, SimpleQueryMessage};
use sqlrender_core::{translate, TargetDialect, TranslateOptions};

fn run(name: &str) {
    let url =
        std::env::var("PG_URL").expect("PG_URL must be set (postgres://user:pass@host:port/db)");
    let script = load_script(name);
    let stmts = prepare(&script, TargetDialect::PostgreSql, "public");
    let mut client = Client::connect(&url, NoTls).expect("connect to PG_URL");
    let mut actual: Vec<Vec<Option<String>>> = Vec::new();
    for s in &stmts {
        let msgs = client
            .simple_query(s)
            .unwrap_or_else(|e| panic!("{name} on postgres: {e}\nstatement: {s}"));
        // Keep only the rows of the last statement that returned any (simple_query yields text cells).
        let mut result: Vec<Vec<Option<String>>> = Vec::new();
        for m in msgs {
            if let SimpleQueryMessage::Row(row) = m {
                if result.is_empty() {
                    result.push(
                        row.columns()
                            .iter()
                            .map(|c| Some(c.name().to_string()))
                            .collect(),
                    );
                }
                result.push(
                    (0..row.len())
                        .map(|i| row.get(i).map(str::to_string))
                        .collect(),
                );
            }
        }
        if !result.is_empty() {
            actual = result;
        }
    }
    assert_result(&script, "postgres", actual);
}

macro_rules! exec_tests {
    ($($name:ident),*) => {$(
        #[test]
        #[ignore = "needs PG_URL; run with --include-ignored"]
        fn $name() { run(stringify!($name)); }
    )*};
}

exec_tests!(
    obs_periods,
    concept_labels,
    visit_windows,
    drug_totals,
    dateadd_month_end,
    datefromparts_month_start
);

#[test]
#[ignore = "DATEDIFF(month): elapsed (SqlRender parity) vs SQL Server boundary counting"]
fn datediff_month_boundary() {
    run("datediff_month_boundary");
}

#[test]
#[ignore = "DATEDIFF(hour|minute|second): EPOCH / 3600 (SqlRender parity) is fractional elapsed time, \
            not SQL Server's boundary count, and fails on DATE values"]
fn datediff_time_units() {
    run("datediff_time_units");
}

/// DatabaseConnector's `insertTable` shape: a `BOOLEAN` column created through translation,
/// then a boolean bound as a parameter (as its JDBC batch insert does). With `BOOLEAN`
/// translated to T-SQL's `BIT`, PostgreSQL rejects the insert ("column is of type bit but
/// expression is of type boolean").
#[test]
#[ignore = "needs PG_URL; run with --include-ignored"]
fn boolean_column_takes_boolean_values() {
    let url =
        std::env::var("PG_URL").expect("PG_URL must be set (postgres://user:pass@host:port/db)");
    let mut client = Client::connect(&url, NoTls).expect("connect to PG_URL");
    let opts = sqlrender_core::TranslateOptions::default();
    for sql in [
        "DROP TABLE IF EXISTS public.ex_booleans;",
        "CREATE TABLE public.ex_booleans (id INT, booleans BOOLEAN);",
    ] {
        let stmt = sqlrender_core::translate(sql, TargetDialect::PostgreSql, &opts)
            .unwrap_or_else(|e| panic!("translate {sql}: {e}"));
        client
            .batch_execute(&stmt)
            .unwrap_or_else(|e| panic!("{e}\nstatement: {stmt}"));
    }
    for (id, b) in [(1i32, true), (2, false)] {
        client
            .execute(
                "INSERT INTO public.ex_booleans (id, booleans) VALUES ($1, $2)",
                &[&id, &b],
            )
            .expect("insert a boolean into the BOOLEAN column");
    }
    let rows: Vec<(i32, bool)> = client
        .query(
            "SELECT id, booleans FROM public.ex_booleans ORDER BY id",
            &[],
        )
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    assert_eq!(rows, vec![(1, true), (2, false)]);
    client
        .batch_execute("DROP TABLE public.ex_booleans")
        .unwrap();
}

/// The `insertTable` shape with literal values: `TRUE` / `FALSE` written in the SQL go into a
/// `BOOLEAN` column. As T-SQL's `1` / `0`, PostgreSQL rejects them ("column is of type boolean
/// but expression is of type integer").
#[test]
#[ignore = "needs PG_URL; run with --include-ignored"]
fn boolean_column_takes_boolean_literals() {
    let url =
        std::env::var("PG_URL").expect("PG_URL must be set (postgres://user:pass@host:port/db)");
    let mut client = Client::connect(&url, NoTls).expect("connect to PG_URL");
    let opts = sqlrender_core::TranslateOptions::default();
    for sql in [
        "DROP TABLE IF EXISTS public.ex_boolean_literals;",
        "CREATE TABLE public.ex_boolean_literals (id INT, booleans BOOLEAN);",
        "INSERT INTO public.ex_boolean_literals (id, booleans) VALUES (1, TRUE), (2, FALSE);",
        "INSERT INTO public.ex_boolean_literals (id, booleans) \
         SELECT 3, TRUE WHERE 1 = 1 UNION ALL SELECT 4, FALSE;",
    ] {
        let stmt = sqlrender_core::translate(sql, TargetDialect::PostgreSql, &opts)
            .unwrap_or_else(|e| panic!("translate {sql}: {e}"));
        client
            .batch_execute(&stmt)
            .unwrap_or_else(|e| panic!("{e}\nstatement: {stmt}"));
    }
    let rows: Vec<(i32, bool)> = client
        .query(
            "SELECT id, booleans FROM public.ex_boolean_literals \
             WHERE booleans = TRUE OR booleans = FALSE ORDER BY id",
            &[],
        )
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    assert_eq!(rows, vec![(1, true), (2, false), (3, true), (4, false)]);
    client
        .batch_execute("DROP TABLE public.ex_boolean_literals")
        .unwrap();
}

/// DatabaseConnector's `insertTable` shape: a T-SQL `FLOAT` column (`FLOAT(53)`, an 8-byte
/// double) created through translation must be `double precision` on PostgreSQL, not `real`;
/// `REAL` and `FLOAT(24)` stay `real`.
#[test]
#[ignore = "needs PG_URL; run with --include-ignored"]
fn float_column_is_double_precision() {
    let url =
        std::env::var("PG_URL").expect("PG_URL must be set (postgres://user:pass@host:port/db)");
    let mut client = Client::connect(&url, NoTls).expect("connect to PG_URL");
    let opts = sqlrender_core::TranslateOptions::default();
    for sql in [
        "DROP TABLE IF EXISTS public.ex_floats;",
        "CREATE TABLE public.ex_floats (a FLOAT, b FLOAT(53), c REAL, d FLOAT(24));",
    ] {
        let stmt = sqlrender_core::translate(sql, TargetDialect::PostgreSql, &opts)
            .unwrap_or_else(|e| panic!("translate {sql}: {e}"));
        client
            .batch_execute(&stmt)
            .unwrap_or_else(|e| panic!("{e}\nstatement: {stmt}"));
    }
    let types: Vec<(String, String)> = client
        .query(
            "SELECT column_name::text, data_type::text FROM information_schema.columns \
             WHERE table_schema = 'public' AND table_name = 'ex_floats' ORDER BY ordinal_position",
            &[],
        )
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    let want = [
        ("a", "double precision"),
        ("b", "double precision"),
        ("c", "real"),
        ("d", "real"),
    ]
    .map(|(c, t)| (c.to_string(), t.to_string()));
    assert_eq!(types, want);
    client.batch_execute("DROP TABLE public.ex_floats").unwrap();
}

/// DatabaseConnector's data-hash query for PostgreSQL (`bulkHashPostgreSql`) uses `float8 '0'`
/// and `::bigint` / `::int` casts; the translation must run on PostgreSQL.
#[test]
#[ignore = "needs PG_URL; run with --include-ignored"]
fn postgres_cast_syntax_data_hash() {
    let url =
        std::env::var("PG_URL").expect("PG_URL must be set (postgres://user:pass@host:port/db)");
    let sql = "SELECT relname AS table_name,
  (CASE
    WHEN c.reltuples < 0 THEN NULL
    WHEN c.relpages = 0 THEN float8 '0'
    ELSE c.reltuples / c.relpages
   END
  * (pg_catalog.pg_relation_size(c.oid)
  / pg_catalog.current_setting('block_size')::int)
  )::bigint AS row_count
FROM   pg_catalog.pg_class c
INNER JOIN pg_catalog.pg_namespace ns
  ON c.relnamespace = ns.oid
WHERE  LOWER(nspname) = 'pg_catalog'
  AND c.relkind IN('r', 't', 'f', 'p');";
    let translated = translate(sql, TargetDialect::PostgreSql, &TranslateOptions::default())
        .unwrap_or_else(|e| panic!("translate: {e}"));
    let mut client = Client::connect(&url, NoTls).expect("connect to PG_URL");
    let rows = client
        .simple_query(&translated)
        .unwrap_or_else(|e| panic!("postgres: {e}\nstatement: {translated}"));
    let rows: Vec<_> = rows
        .into_iter()
        .filter_map(|m| match m {
            SimpleQueryMessage::Row(row) => Some(row),
            _ => None,
        })
        .collect();
    assert!(!rows.is_empty(), "no pg_catalog tables: {translated}");
    for row in &rows {
        if let Some(count) = row.get(1) {
            count
                .parse::<i64>()
                .unwrap_or_else(|e| panic!("row_count {count:?} is not a bigint: {e}"));
        }
    }
}

/// HANA statements translated by polyglot's HANA dialect (the `translate_from` pipeline is not
/// used yet), evaluated on PostgreSQL.
fn hana_values(cases: &[(&str, &str)], normalise: bool) {
    let url =
        std::env::var("PG_URL").expect("PG_URL must be set (postgres://user:pass@host:port/db)");
    let mut client = Client::connect(&url, NoTls).expect("connect to PG_URL");
    let mut failures = Vec::new();
    for (sql, expected) in cases {
        let translated = hana_to(sql, "postgresql");
        let value = client.simple_query(&translated).map(|messages| {
            messages.iter().find_map(|m| match m {
                SimpleQueryMessage::Row(row) if normalise => Some(normalise_cell(row.get(0))),
                SimpleQueryMessage::Row(row) => Some(row.get(0).unwrap_or_default().to_string()),
                _ => None,
            })
        });
        match value {
            Ok(Some(value)) if value == *expected => {}
            other => failures.push(format!(
                "{sql}\n  postgres: {translated}\n  expected {expected}, got {other:?}"
            )),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
#[ignore = "needs PG_URL; run with --include-ignored"]
fn hana_functions() {
    hana_values(FUNCTIONS, true);
}

#[test]
#[ignore = "needs PG_URL; run with --include-ignored"]
fn hana_date_difference_semantics() {
    hana_values(DATE_DIFFERENCES, true);
}

#[test]
#[ignore = "needs PG_URL; run with --include-ignored"]
fn hana_date_results_stay_dates() {
    hana_values(DATE_TYPED, false);
}

/// Runs `steps` on a new connection; the value of the last one.
fn hana_script(steps: &[Step]) -> Result<String, String> {
    let url =
        std::env::var("PG_URL").expect("PG_URL must be set (postgres://user:pass@host:port/db)");
    let mut client = Client::connect(&url, NoTls).map_err(|e| e.to_string())?;
    let mut value = None;
    for step in steps {
        let sql = match step {
            Step::Hana(sql) => hana_translate(sql, "postgresql"),
            Step::Native(sql) => sql.to_string(),
        };
        let messages = client
            .simple_query(&sql)
            .map_err(|e| format!("{sql}: {e}"))?;
        value = messages.iter().find_map(|m| match m {
            SimpleQueryMessage::Row(row) => Some(normalise_cell(row.get(0))),
            _ => None,
        });
    }
    value.ok_or_else(|| "no row".to_string())
}

#[test]
#[ignore = "needs PG_URL; run with --include-ignored"]
fn regex_flag_i_is_case_insensitive() {
    for (sql, expected) in REGEX_FLAG_I {
        assert_eq!(
            hana_script(&[Step::Hana(sql)]).as_deref(),
            Ok(*expected),
            "{sql}"
        );
    }
}

#[test]
#[ignore = "needs PG_URL; run with --include-ignored"]
fn hana_predicates_and_statements() {
    let mut failures = Vec::new();
    for (steps, expected) in PREDICATES {
        let value = hana_script(steps);
        if value.as_deref() != Ok(*expected) {
            let Step::Hana(query) = steps.last().unwrap() else {
                unreachable!()
            };
            failures.push(format!("{query}\n  expected {expected}, got {value:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A HANA probe on PostgreSQL: its setup and teardown run as written.
fn run_probe(client: &mut Client, probe: &Probe) -> ProbeOutcome {
    let sql = match probe_translation(probe, "postgresql") {
        Ok(sql) => sql,
        Err(outcome) => return outcome,
    };
    for setup in &probe.setup {
        client
            .simple_query(setup)
            .unwrap_or_else(|e| panic!("{}: {setup}: {e}", probe.id));
    }
    let outcome = match client.simple_query(&sql) {
        Ok(messages) => ProbeOutcome::Rows(
            messages
                .iter()
                .filter_map(|m| match m {
                    SimpleQueryMessage::Row(row) => Some(
                        (0..row.len())
                            .map(|i| row.get(i).map(str::to_string))
                            .collect(),
                    ),
                    _ => None,
                })
                .collect(),
        ),
        Err(e) => ProbeOutcome::Failed(
            e.as_db_error()
                .map_or_else(|| e.to_string(), |db| db.message().to_string()),
        ),
    };
    for teardown in &probe.teardown {
        client
            .simple_query(teardown)
            .unwrap_or_else(|e| panic!("{}: {teardown}: {e}", probe.id));
    }
    outcome
}

/// Every HANA probe gives HANA Express's result on PostgreSQL, or is rejected as its
/// expectation says (`common::hana::probe_expectation`).
#[test]
#[ignore = "needs PG_URL; run with --include-ignored"]
fn hana_probes_match_hana_express() {
    let url =
        std::env::var("PG_URL").expect("PG_URL must be set (postgres://user:pass@host:port/db)");
    let mut client = Client::connect(&url, NoTls).expect("connect to PG_URL");
    let failures: Vec<String> = probes()
        .iter()
        .filter_map(|probe| check_probe(probe, "postgresql", &run_probe(&mut client, probe)).err())
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// CAST(? AS INT) and TO_INTEGER(?) with a text parameter bound by the client: the parameter is
/// read as text, so PostgreSQL can type it. `'10'` converts and `'10.9'` fails, as HANA's
/// probe-cast-varchar-10-int and probe-cast-varchar-10.9-int show.
#[test]
#[ignore = "needs PG_URL; run with --include-ignored"]
fn hana_integer_conversion_of_a_text_parameter() {
    let url =
        std::env::var("PG_URL").expect("PG_URL must be set (postgres://user:pass@host:port/db)");
    let mut client = Client::connect(&url, NoTls).expect("connect to PG_URL");
    let all = probes();
    let probe = |id: &str| all.iter().find(|p| p.id == id).expect(id);
    let (_, ok_rows) = probe("probe-cast-varchar-10-int")
        .hana
        .clone()
        .expect("HANA's rows");
    let want = ok_rows[0][0].as_i64().expect("an integer");
    assert!(probe("probe-cast-varchar-10.9-int").hana.is_none());
    let opts = TranslateOptions::new().with_param_style(sqlrender_core::ParamStyle::Dollar);
    for sql in [
        "SELECT CAST(? AS INT) FROM DUMMY",
        "SELECT TO_INTEGER(?) FROM DUMMY",
    ] {
        let pg = sqlrender_core::translate_from(sql, "hana", "postgresql", &opts)
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
        let row = client
            .query_one(pg.as_str(), &[&"10"])
            .unwrap_or_else(|e| panic!("{pg}: {e}"));
        assert_eq!(i64::from(row.get::<_, i32>(0)), want, "{pg}");
        let error = client.query_one(pg.as_str(), &[&"10.9"]).expect_err(&pg);
        let message = error.as_db_error().map(|db| db.message().to_string());
        assert!(
            message
                .as_deref()
                .is_some_and(|m| m.contains("not a valid number string")),
            "{pg}: {error}"
        );
    }
}
