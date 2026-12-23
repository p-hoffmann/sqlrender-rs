mod common;

use serde::Deserialize;
use sqlrender_core::engine::Support;
use sqlrender_core::{
    capabilities, guarded, supported_dialects, translate, translate_from,
    translate_single_statement, Engine, TargetDialect, TranslateError, TranslateOptions,
};
use std::collections::HashSet;

fn duck(sql: &str) -> Result<String, TranslateError> {
    translate(sql, TargetDialect::DuckDb, &TranslateOptions::default())
}

#[test]
fn keeps_unrendered_params() {
    let out = duck("DELETE FROM @target.cohort WHERE id IN (@ids)").unwrap();
    assert!(out.contains("@target.cohort"), "{out}");
    assert!(out.contains("(@ids)"), "{out}");
}

#[test]
fn hint_survives_translation() {
    let out = duck("--HINT DISTRIBUTE_ON_KEY(person_id)\nSELECT a FROM b").unwrap();
    assert!(
        out.starts_with("--HINT DISTRIBUTE_ON_KEY(person_id)\n"),
        "{out}"
    );
    assert!(out.contains("SELECT a FROM b"), "{out}");
    assert_eq!(out.matches("HINT").count(), 1, "{out}");
}

#[test]
fn translates_expression_fragment() {
    let out = duck("ISNULL(a, 0)").unwrap();
    assert!(!out.to_ascii_uppercase().contains("SELECT"), "{out}");
    assert!(out.to_ascii_uppercase().contains("COALESCE"), "{out}");
}

#[test]
fn broken_sql_is_parse_error() {
    let err = duck("SELECT FROM WHERE (").unwrap_err();
    assert!(
        matches!(err, TranslateError::Parse { statement: 1, .. }),
        "{err:?}"
    );
}

#[test]
fn garbage_is_not_a_fragment() {
    for sql in [
        "SELEC a FROM t",
        "TRUNCAT #t",
        "UPDATE STATISTICS",
        "my_table x",
        "DELET FROM t",
    ] {
        for target in [TargetDialect::DuckDb, TargetDialect::PostgreSql] {
            let r = translate(sql, target, &TranslateOptions::default());
            assert!(
                matches!(r, Err(TranslateError::Parse { statement: 1, .. })),
                "{sql} ({}): {r:?}",
                target.name()
            );
        }
    }
}

#[test]
fn real_fragments_still_translate() {
    assert_eq!(
        duck("DATEADD(mm,2,date)").unwrap(),
        "(date + TO_MONTHS(CAST(2 AS INTEGER)))"
    );
    assert_eq!(duck("ISNULL(a, 0)").unwrap(), "COALESCE(a, 0)");
    assert_eq!(duck("a + ';b'").unwrap(), "a || ';b'");
    assert_eq!(duck("x AS y").unwrap(), "x AS y");
}

#[test]
fn parse_error_reports_statement_number() {
    let err = duck("SELECT 1; SELECT FROM WHERE (;").unwrap_err();
    assert!(
        matches!(err, TranslateError::Parse { statement: 2, .. }),
        "{err:?}"
    );
}

#[test]
fn engine_panic_is_error() {
    let res = guarded(|| -> () { panic!("boom") });
    match res {
        Err(TranslateError::Engine(msg)) => assert!(msg.contains("boom"), "{msg}"),
        other => panic!("expected Engine error, got {other:?}"),
    }
}

#[test]
fn guarded_passes_value_through() {
    assert_eq!(guarded(|| 42).unwrap(), 42);
}

#[test]
fn every_dialect_is_supported() {
    assert_eq!(supported_dialects().len(), TargetDialect::all().len());
    for &d in TargetDialect::all() {
        let out = translate("SELECT a FROM t", d, &TranslateOptions::default());
        assert!(
            out.as_ref()
                .is_ok_and(|o| o.eq_ignore_ascii_case("SELECT a FROM t")),
            "{d:?}: {out:?}"
        );
    }
}

#[test]
fn translate_single_statement_rejects_two() {
    let err = translate_single_statement(
        "SELECT 1; SELECT 2;",
        TargetDialect::DuckDb,
        &TranslateOptions::default(),
    )
    .unwrap_err();
    assert!(
        matches!(err, TranslateError::MultipleStatements(_)),
        "{err:?}"
    );
}

#[test]
fn translate_single_statement_strips_terminator() {
    let out = translate_single_statement(
        "SELECT TOP 1 a FROM t;",
        TargetDialect::DuckDb,
        &TranslateOptions::default(),
    )
    .unwrap();
    assert_eq!(out, "SELECT a FROM t LIMIT 1");
}

#[test]
fn invalid_session_id_errors() {
    let opts = TranslateOptions::new().with_session_id("1abcdefg");
    let err = translate("SELECT 1", TargetDialect::DuckDb, &opts).unwrap_err();
    assert_eq!(
        err,
        TranslateError::InvalidSessionId("Session ID does not start with a letter".into())
    );
}

#[test]
fn session_id_validation_texts() {
    let check = |id: &str| {
        let opts = TranslateOptions::new().with_session_id(id);
        translate("SELECT 1", TargetDialect::DuckDb, &opts)
    };
    assert_eq!(
        check("abc").unwrap_err(),
        TranslateError::InvalidSessionId("Session ID has length 3, should be 8".into())
    );
    assert_eq!(
        check("abcdef-g").unwrap_err(),
        TranslateError::InvalidSessionId("Illegal character in session ID".into())
    );
    assert!(check("abcdefg1").is_ok());
}

#[test]
fn generated_session_ids_are_valid() {
    for id in [
        sqlrender_core::generate_session_id(),
        sqlrender_core::global_session_id().to_string(),
    ] {
        assert_eq!(id.len(), 8, "{id}");
        assert!(id.as_bytes()[0].is_ascii_lowercase(), "{id}");
        assert!(
            id.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()),
            "{id}"
        );
    }
    assert_eq!(
        sqlrender_core::global_session_id(),
        sqlrender_core::global_session_id()
    );
}

#[test]
fn joins_statements_and_keeps_trailing_terminator() {
    assert_eq!(
        duck("SELECT TOP 1 a FROM t; SELECT 2;").unwrap(),
        "SELECT a FROM t LIMIT 1;\nSELECT 2;"
    );
    assert_eq!(
        duck("SELECT TOP 1 a FROM t; SELECT 2").unwrap(),
        "SELECT a FROM t LIMIT 1;\nSELECT 2"
    );
}

/// With an empty pipeline the OHDSI read dialect must behave exactly like polyglot's own
/// tsql → target transpile: our hook adds nothing and removes none of polyglot's rewrites.
#[test]
fn empty_pipeline_matches_polyglot_transpile() {
    for sql in [
        "SELECT TOP 1 a FROM t",
        "SELECT ISNULL(a, 0) FROM t",
        "SELECT DATEADD(day, 1, a) FROM t",
    ] {
        for (target, name) in [
            (TargetDialect::DuckDb, "duckdb"),
            (TargetDialect::PostgreSql, "postgresql"),
        ] {
            let ours = sqlrender_core::__translate_statement_empty_pipeline(sql, target).unwrap();
            let theirs = polyglot_sql::transpile_by_name(sql, "tsql", name).unwrap();
            assert_eq!(vec![ours], theirs, "{sql} -> {name}");
        }
    }
}

#[test]
fn keeps_params_in_expressions_for_all_targets() {
    for target in sqlrender_core::supported_dialects() {
        let out = translate(
            "SELECT @a FROM @s.t WHERE x = @b AND y IN (@ids, 2)",
            *target,
            &TranslateOptions::default(),
        )
        .unwrap();
        for p in ["@a", "@s.t", "= @b", "(@ids, 2)"] {
            assert!(out.contains(p), "{}: {out}", target.name());
        }
    }
}

#[test]
fn long_union_chain_translates() {
    let sql = (0..600)
        .map(|i| format!("SELECT {i} AS n FROM #t"))
        .collect::<Vec<_>>()
        .join(" UNION ALL ");
    for target in [TargetDialect::DuckDb, TargetDialect::PostgreSql] {
        let out = translate(&sql, target, &TranslateOptions::default())
            .unwrap_or_else(|e| panic!("{}: {e}", target.name()));
        assert_eq!(out.matches("UNION ALL").count(), 599);
        assert!(!out.contains('#'));
    }
}

#[test]
fn guard_limit_is_engine_error() {
    // Far past any limit: nesting deeper than the parser's depth guard.
    let sql = format!("SELECT {}1{}", "(".repeat(5000), ")".repeat(5000));
    match duck(&sql) {
        Err(TranslateError::Engine(m)) => assert!(m.contains("E_GUARD_"), "{m}"),
        other => panic!("expected Engine error, got {other:?}"),
    }
}

#[test]
fn render_and_split_are_at_the_crate_root() {
    assert_eq!(
        sqlrender_core::render("SELECT @a", &[("a", "1")]).unwrap(),
        "SELECT 1"
    );
    assert_eq!(
        sqlrender_core::render_check("SELECT 1", &[("a", "1")]),
        vec!["Parameter 'a' not found in SQL"]
    );
    assert_eq!(
        sqlrender_core::split_sql("SELECT 1; SELECT 2;"),
        vec!["SELECT 1", "SELECT 2"]
    );
}

#[test]
fn options_builders() {
    let opts = TranslateOptions::new()
        .with_temp_emulation_schema("scratch")
        .with_session_id("abcdefgh");
    assert_eq!(opts.temp_emulation_schema.as_deref(), Some("scratch"));
    assert_eq!(opts.session_id.as_deref(), Some("abcdefgh"));
    assert_eq!(TranslateOptions::new(), TranslateOptions::default());
}

/// Blank statements (`;;`, or only a comment between two `;`) keep their `;` on every target,
/// as before Snowflake's dropped statements were added.
#[test]
fn blank_statements_keep_their_semicolon() {
    let opts = TranslateOptions::new().with_session_id("abcdefgh");
    for t in [
        TargetDialect::DuckDb,
        TargetDialect::PostgreSql,
        TargetDialect::SqlServer,
    ] {
        let out = |sql: &str| translate(sql, t, &opts).unwrap();
        assert_eq!(
            out("SELECT 1;;SELECT 2;"),
            "SELECT 1;\n;\nSELECT 2;",
            "{}",
            t.name()
        );
        assert_eq!(
            out("SELECT 1;/*c*/;SELECT 2;"),
            "SELECT 1;\n;\nSELECT 2;",
            "{}",
            t.name()
        );
        // A leading `;` is its own statement in SqlRender's split (`;`), which does not parse:
        // the same error as before.
        assert!(
            matches!(
                translate(";/*c*/;", t, &opts),
                Err(TranslateError::Parse { statement: 1, .. })
            ),
            "{}",
            t.name()
        );
    }
}

/// A statement Snowflake drops (`UPDATE STATISTICS`, SqlRender's empty replacement) goes with
/// its `;` and its SqlRender-stripped hints; a blank one stays.
#[test]
fn snowflake_drops_a_statement_with_its_semicolon() {
    let opts = TranslateOptions::new().with_session_id("abcdefgh");
    let sf = |sql: &str| translate(sql, TargetDialect::Snowflake, &opts).unwrap();
    assert_eq!(sf("UPDATE STATISTICS t;"), "");
    assert_eq!(
        sf("SELECT 1;\nUPDATE STATISTICS t;\nSELECT 2;"),
        "SELECT 1;\nSELECT 2;"
    );
    assert_eq!(sf("SELECT 1;\nUPDATE STATISTICS t"), "SELECT 1;");
    assert_eq!(
        sf("SELECT 1;\n--HINT DISTRIBUTE_ON_KEY(a)\nUPDATE STATISTICS t;\nSELECT 2;"),
        "SELECT 1;\nSELECT 2;"
    );
    assert_eq!(sf("SELECT 1;;SELECT 2;"), "SELECT 1;\n;\nSELECT 2;");
    assert_eq!(
        sf("--HINT DISTRIBUTE_ON_KEY(a)\nCREATE TABLE t (a INT);"),
        "CREATE TABLE t (a INT);"
    );
}

/// `IF <condition> <statement>` without a rule is an error (not untranslated T-SQL) on every
/// target but the T-SQL family, also through `translate_single_statement` and `transpile`.
#[test]
fn untranslatable_if_errors_through_every_entry_point() {
    let sql = "IF (1=1) SELECT a INTO #t FROM b";
    for t in [
        TargetDialect::DuckDb,
        TargetDialect::PostgreSql,
        TargetDialect::Sqlite,
        TargetDialect::Redshift,
        TargetDialect::Snowflake,
        TargetDialect::Oracle,
    ] {
        let opts = TranslateOptions::default();
        for got in [
            translate(sql, t, &opts),
            translate_single_statement(sql, t, &opts),
        ] {
            match got {
                Err(TranslateError::Parse { message, .. }) => {
                    assert!(
                        message.contains("IF") && message.contains(t.name()),
                        "{message}"
                    )
                }
                other => panic!("{}: expected an error, got {other:?}", t.name()),
            }
        }
        assert!(sqlrender_core::transpile(sql, "ohdsi", t.name()).is_err());
    }
    assert_eq!(
        translate(sql, TargetDialect::SqlServer, &TranslateOptions::default()).unwrap(),
        sql
    );
}

/// SqlRender's `...@([0-9]+|y)a` → `xxx@a` rows (duckdb, trexdb, postgresql and sqlite share
/// the plain form; SQL Server and Snowflake also join a qualified name in front with `x`).
/// SQLite extended has no such row, so `...1` stays and does not parse.
#[test]
fn dbplyr_aliases_follow_sqlrender() {
    let opts = TranslateOptions::default();
    for t in [
        TargetDialect::DuckDb,
        TargetDialect::TrexDb,
        TargetDialect::PostgreSql,
        TargetDialect::Sqlite,
        TargetDialect::Redshift,
        TargetDialect::Oracle,
        TargetDialect::Pdw,
        TargetDialect::Synapse,
    ] {
        assert_eq!(
            translate("SELECT a AS a...1, b AS q01...y FROM t", t, &opts).unwrap(),
            "SELECT a AS axxx1, b AS q01xxxy FROM t",
            "{}",
            t.name()
        );
        assert_eq!(
            translate("SELECT 'a...1' AS x FROM t", t, &opts).unwrap(),
            "SELECT 'a...1' AS x FROM t",
            "{}",
            t.name()
        );
    }
    assert!(translate(
        "SELECT a AS a...1 FROM t",
        TargetDialect::SqliteExtended,
        &opts
    )
    .is_err());
}

/// DatabaseConnector's data-hash query for PostgreSQL (`bulkHashPostgreSql`, abbreviated) is
/// written in PostgreSQL syntax: `float8 '0'` and `::bigint` / `::int` casts. Both are accepted
/// in the input and generated as ordinary casts.
const DATA_HASH_PG: &str = "SELECT relname AS table_name,
  (CASE
    WHEN c.reltuples < 0 THEN NULL       -- never vacuumed
    WHEN c.relpages = 0 THEN float8 '0'  -- empty table
    ELSE c.reltuples / c.relpages
   END
  * (pg_catalog.pg_relation_size(c.oid)
  / pg_catalog.current_setting('block_size')::int)
  )::bigint AS row_count
FROM   pg_catalog.pg_class c
INNER JOIN pg_catalog.pg_namespace ns
  ON c.relnamespace = ns.oid
WHERE  LOWER(nspname) = 'cdm'
  AND c.relkind IN('r', 't', 'f', 'p');";

#[test]
fn postgres_cast_syntax_in_input_translates() {
    let opts = TranslateOptions::default();
    let out = translate(DATA_HASH_PG, TargetDialect::PostgreSql, &opts)
        .unwrap_or_else(|e| panic!("postgresql: {e}"));
    let flat = out.to_ascii_uppercase();
    assert!(flat.contains("'0' AS DOUBLE PRECISION"), "{out}");
    assert!(flat.contains("BIGINT"), "{out}");
    assert!(!flat.contains("FLOAT8"), "{out}");
    let out = translate(
        "SELECT a::bigint, float8 '0', CAST(b AS INT)::text FROM t;",
        TargetDialect::PostgreSql,
        &opts,
    )
    .unwrap();
    assert_eq!(
        out,
        "SELECT CAST(a AS BIGINT), CAST('0' AS DOUBLE PRECISION), CAST(CAST(b AS INT) AS TEXT) FROM t;"
    );
    for &target in TargetDialect::all() {
        translate(
            "SELECT a::bigint, float8 '0', CAST(b AS INT)::text FROM t;",
            target,
            &opts,
        )
        .unwrap_or_else(|e| panic!("{}: {e}", target.name()));
    }
}

/// T-SQL's own `::` calls static methods of CLR types; it is not a cast.
#[test]
fn tsql_static_method_call_is_kept() {
    let out = translate(
        "SELECT geography::Point(47.65, -122.34, 4326) AS p;",
        TargetDialect::SqlServer,
        &TranslateOptions::default(),
    )
    .unwrap();
    assert!(
        out.contains("geography::Point(47.65, -122.34, 4326)"),
        "{out}"
    );
}

#[derive(Deserialize)]
struct CorpusCase {
    sql: String,
    temp_emulation_schema: Option<String>,
}

/// `translate` is `translate_from` with `"sql server"` input: byte-identical output (or the same
/// error) for every distinct input of SqlRender's fixtures on every target.
#[test]
fn translate_equals_translate_from_sql_server() {
    let mut inputs = Vec::new();
    let mut seen = HashSet::new();
    for file in ["sqlrender/translate.json", "sqlrender/patterns.json"] {
        let fx = common::load::<CorpusCase>(file);
        for c in fx.cases {
            let key = (
                fx.session_id.clone(),
                c.sql.clone(),
                c.temp_emulation_schema.clone(),
            );
            if seen.insert(key) {
                inputs.push((fx.session_id.clone(), c.sql, c.temp_emulation_schema));
            }
        }
    }
    let failures: Vec<String> = std::thread::scope(|scope| {
        let handles: Vec<_> = TargetDialect::all()
            .iter()
            .map(|&target| {
                let inputs = &inputs;
                scope.spawn(move || {
                    let mut failures = Vec::new();
                    for (session_id, sql, schema) in inputs {
                        let mut opts = TranslateOptions::new().with_session_id(session_id.clone());
                        opts.temp_emulation_schema = schema.clone();
                        let want = translate(sql, target, &opts);
                        let got = translate_from(sql, "sql server", target.name(), &opts);
                        if got != want {
                            failures.push(format!(
                                "{} {sql:?}: translate {want:?}, translate_from {got:?}",
                                target.name()
                            ));
                        }
                    }
                    failures
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect()
    });
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A source whose pairs are Exact only says so, not that the pair has no route.
#[cfg(all(
    feature = "engine-duckdb",
    feature = "engine-postgresql",
    feature = "engine-oracle"
))]
#[test]
fn translate_from_exact_only_sources_name_the_route() {
    let d = TranslateOptions::default();
    for (source, display, target) in [
        ("postgresql", "PostgreSQL", "duckdb"),
        ("oracle", "Oracle", "duckdb"),
    ] {
        assert_eq!(
            translate_from("select 1", source, target, &d),
            Err(TranslateError::Unsupported {
                construct: format!(
                    "{display} input (Exact only: translate_between with the target's catalog)"
                ),
                target: target.to_string(),
            }),
            "{source} -> {target}"
        );
    }
}

/// `translate_from` reads the engines with a source side, by their names in any case: an
/// unknown target is then the error, not the source.
#[test]
fn source_dialect_names() {
    let opts = TranslateOptions::default();
    for source in ["sql server", "HANA", " DuckDB ", "postgresql", "Oracle"] {
        match translate_from("SELECT 1", source, "nosuchdb", &opts) {
            Err(TranslateError::UnknownDialect(msg)) => {
                assert!(
                    msg.starts_with("nosuchdb (valid dialects: "),
                    "{source}: {msg}"
                )
            }
            other => panic!("{source}: {other:?}"),
        }
    }
    // PDW, Synapse and TrexDB share another engine's profile: they are no source.
    for source in ["mysql", "pdw", "synapse", "trexdb"] {
        let err = translate_from("SELECT 1", source, "duckdb", &opts).unwrap_err();
        assert!(matches!(err, TranslateError::UnknownDialect(_)), "{err:?}");
        assert!(
            err.to_string()
                .contains("sql server, hana, duckdb, postgresql, oracle"),
            "{err}"
        );
    }
}

#[test]
fn translate_from_rejects_unknown_dialects() {
    let opts = TranslateOptions::default();
    assert!(matches!(
        translate_from("SELECT 1", "mysql", "duckdb", &opts),
        Err(TranslateError::UnknownDialect(_))
    ));
    for source in ["sql server", "hana", "duckdb"] {
        assert!(matches!(
            translate_from("SELECT 1", source, "nosuchdb", &opts),
            Err(TranslateError::UnknownDialect(_))
        ));
    }
    // DuckDB input translates to HANA only, through translate_duckdb_to_hana.
    for target in ["hana", "HANA", "postgresql"] {
        assert!(matches!(
            translate_from("SELECT 1", "duckdb", target, &opts),
            Err(TranslateError::Unsupported { .. })
        ));
    }
}

/// `translate_from` routes by the engine table; its results and error texts stay as before.
#[test]
fn translate_from_routes_by_profile_table() {
    let d = TranslateOptions::default();
    let unsupported = |construct: &str, target: &str| {
        Err(TranslateError::Unsupported {
            construct: construct.to_string(),
            target: target.to_string(),
        })
    };
    let no_catalog = "DuckDB input without a HANA catalog (see translate_duckdb_to_hana)";
    assert_eq!(
        translate_from("select 1", "duckdb", "postgresql", &d),
        unsupported(no_catalog, "postgresql")
    );
    assert_eq!(
        translate_from("select 1", "duckdb", "hana", &d),
        unsupported(no_catalog, "hana")
    );
    // The target as the caller wrote it.
    assert_eq!(
        translate_from("select 1", "duckdb", " HANA ", &d),
        unsupported(no_catalog, " HANA ")
    );
    for (source, target) in [("duckdb", "nope"), ("sql server", "hana"), ("hana", "hana")] {
        match translate_from("select 1", source, target, &d) {
            Err(TranslateError::UnknownDialect(msg)) => assert!(
                msg.starts_with(&format!("{target} (valid dialects: ")),
                "{source} -> {target}: {msg}"
            ),
            other => panic!("{source} -> {target}: {other:?}"),
        }
    }
    assert_eq!(
        translate_from("select 1", "mysql", "duckdb", &d),
        Err(TranslateError::UnknownDialect(
            "mysql (valid source dialects: sql server, hana, duckdb, postgresql, oracle)"
                .to_string()
        ))
    );
    // As `hana_read::unverified_targets_reject_hana_input` pins it, statement by statement:
    // blank input has no statement to reject.
    assert_eq!(
        translate_from("select 1", "hana", "oracle", &d),
        unsupported(
            "HANA input (no verified mappings for this target)",
            "oracle"
        )
    );
    assert_eq!(translate_from("", "hana", "oracle", &d), Ok(String::new()));
    // The targets each source reaches: HANA's verified Preserving ones, DuckDB's Exact ones
    // (with the target's catalog), every SqlRender dialect from OHDSI SQL.
    let targets = |from: Engine, reaches: fn(Engine, Engine) -> bool| -> Vec<Engine> {
        Engine::ALL
            .into_iter()
            .filter(|&to| reaches(from, to))
            .collect()
    };
    assert_eq!(
        targets(Engine::Hana, |from, to| capabilities(from, to).preserving
            == Support::Verified),
        [Engine::PostgreSql, Engine::DuckDb, Engine::TrexDb]
    );
    #[cfg(feature = "exact")]
    assert_eq!(
        targets(Engine::DuckDb, |from, to| capabilities(from, to).exact),
        [
            Engine::SqlServer,
            Engine::Oracle,
            Engine::PostgreSql,
            Engine::Hana
        ]
    );
    for &to in supported_dialects() {
        assert!(
            capabilities(Engine::SqlServer, to).compatible,
            "{}",
            to.name()
        );
    }
}
