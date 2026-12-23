//! The any-to-any entry point (`translate_between`) over the existing paths: Compatible mode is
//! `translate`, Preserving HANA input is `translate_from`, Exact DuckDB → HANA is
//! `translate_duckdb_to_hana_with_params`, Exact HANA → DuckDB runs the same walker by the
//! pair's rules, and the mode rules decline or fall back as they say.

#[path = "common/hana_catalog.rs"]
mod hana_catalog;

use hana_catalog::Catalog as Cdm;
use serde::Deserialize;
use sqlrender_core::engine::{
    column_type, views, Capabilities, Fallback, NType, NameScope, OutputNames, Support,
};
use sqlrender_core::{
    capabilities, supported_dialects, translate, translate_between,
    translate_duckdb_to_hana_with_params, translate_from, DuckDbParamType, Engine, Mode, Options,
    ParamRule, ParamStyle, ParamType, ParamValue, TranslateError, TranslateOptions,
};
use std::path::{Path, PathBuf};

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn read(path: &str) -> String {
    let path = fixtures_dir().join(path);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"))
}

#[derive(Deserialize)]
struct TranslateFixture {
    session_id: String,
    cases: Vec<TranslateCase>,
}

#[derive(Deserialize)]
struct TranslateCase {
    id: String,
    sql: String,
    temp_emulation_schema: Option<String>,
}

/// Every case of `fixtures/sqlrender/translate.json`, for every supported dialect: Compatible
/// mode gives `translate`'s text, or its error.
#[test]
fn compatible_equals_translate() {
    let fx: TranslateFixture =
        serde_json::from_str(&read("sqlrender/translate.json")).expect("parse translate.json");
    assert!(!fx.cases.is_empty());
    // One thread per dialect: every case runs once per dialect.
    std::thread::scope(|s| {
        for &target in supported_dialects() {
            let fx = &fx;
            s.spawn(move || {
                for c in &fx.cases {
                    let mut opts = TranslateOptions::new().with_session_id(fx.session_id.clone());
                    opts.temp_emulation_schema = c.temp_emulation_schema.clone();
                    let want = translate(&c.sql, target, &opts);
                    let got = translate_between(
                        &c.sql,
                        Engine::SqlServer,
                        target,
                        &Options::compatible(opts),
                    )
                    .map(|t| {
                        assert_eq!(t.mode, Mode::Compatible, "{}", c.id);
                        t.joined()
                    });
                    assert_eq!(got, want, "{} for {}", c.id, target.name());
                }
            });
        }
    });
}

#[derive(Deserialize)]
struct CorpusRow {
    id: String,
    sql: String,
    params: Vec<String>,
}

/// The options D2E translates a corpus statement with (`tests/common/hana_corpus.rs`).
fn corpus_options(params: &[String]) -> TranslateOptions {
    let types = params.iter().map(|p| match p.as_str() {
        "num" | "integer" => ParamType::Number,
        "time" => ParamType::Date,
        _ => ParamType::Text,
    });
    TranslateOptions::new()
        .with_schema_placeholder("SCHEMA", "cdm")
        .with_schema_placeholder("SCHEMA_DIRECT_CONN", "cdm")
        .with_schema_placeholder("VOCAB_SCHEMA", "vocab")
        .with_schema_placeholder("RESULT_SCHEMA", "results")
        .with_param_style(ParamStyle::Dollar)
        .with_param_types(types)
        .with_upsert_key("ConfigDbModels_UserDefaultConfig", ["User", "ConfigType"])
}

/// Every statement of the HANA corpus, to PostgreSQL and DuckDB: Preserving mode gives
/// `translate_from`'s text, or its error.
#[test]
fn preserving_equals_hana_path() {
    let text = read("hana/corpus.jsonl");
    let rows: Vec<CorpusRow> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("parse corpus row"))
        .collect();
    assert!(!rows.is_empty());
    for row in &rows {
        let opts = corpus_options(&row.params);
        for target in [Engine::PostgreSql, Engine::DuckDb] {
            let want = translate_from(&row.sql, "hana", target.name(), &opts);
            let got = translate_between(
                &row.sql,
                Engine::Hana,
                target,
                &Options::preserving(opts.clone()),
            )
            .map(|t| {
                assert_eq!(t.mode, Mode::Preserving, "{}", row.id);
                t.joined()
            });
            assert_eq!(got, want, "{} to {}", row.id, target.name());
        }
    }
}

/// Exact DuckDB → HANA over the test catalog, as trex calls it.
fn exact<'a>(catalog: &'a Cdm, params: &[DuckDbParamType]) -> Options<'a> {
    Options {
        mode: Mode::Exact,
        catalog: Some(catalog),
        view: &views::TREX_HANA_SCAN,
        names: NameScope {
            catalog_alias: Some("h".to_string()),
            default_schema: None,
        },
        params: params.iter().copied().map(NType::from).collect(),
        output: OutputNames::Positional,
        ..Options::default()
    }
}

/// The statements of `tests/duckdb_to_hana.rs::parameters`: Exact mode gives the fields of
/// `translate_duckdb_to_hana_with_params`'s result, or its error, and admits the same values.
#[test]
fn exact_equals_pushdown() {
    use DuckDbParamType as T;
    let cases: &[(&str, &[T])] = &[
        (
            "select person_id from h.cdm.person where person_id = $2 and year_of_birth in ($1, $2)",
            &[T::Integer, T::BigInt],
        ),
        (
            "select $2 as v, concept_id from h.cdm.concept where concept_code = $1",
            &[T::Varchar, T::SmallInt],
        ),
        ("select avg($1) from h.cdm.person", &[T::Integer]),
        (
            "select person_id + $1 as x from h.cdm.person order by x",
            &[T::BigInt],
        ),
        (
            "select case when concept_code = $1 then $2 else 0 end from h.cdm.concept",
            &[T::Varchar, T::Integer],
        ),
        (
            "select person_id from h.cdm.person where $1 is null or person_id = $1",
            &[T::BigInt],
        ),
        (
            "select person_id from h.cdm.person where cast($1 as varchar) = '1'",
            &[T::TinyInt],
        ),
        (
            "select concept_id from h.cdm.concept where upper(concept_code) = upper($1)",
            &[T::Varchar],
        ),
        ("select person_id from h.cdm.person", &[T::Other]),
        ("select * from h.cdm.measurement", &[]),
        // Declined.
        (
            "select person_id from h.cdm.person where person_id = ?",
            &[T::BigInt],
        ),
        (
            "select person_id from h.cdm.person where person_id = $1",
            &[T::Other],
        ),
        (
            "select person_id from h.cdm.person where person_id = $1",
            &[],
        ),
        (
            "select concept_id from h.cdm.concept where concept_code < $1",
            &[T::Varchar],
        ),
        ("select -$1 from h.cdm.person", &[T::Varchar]),
        ("select person_id from h.cdm.nope", &[]),
        ("select from", &[]),
    ];
    let long = "x".repeat(5001);
    let values = [
        ParamValue::Null,
        ParamValue::Text("diab"),
        ParamValue::Text("straße"),
        ParamValue::Text(&long),
        ParamValue::Integer(1),
        ParamValue::Integer(300),
        ParamValue::Integer(70_000),
        ParamValue::Integer(i64::MAX),
        ParamValue::Integer(-1),
    ];
    for &(sql, params) in cases {
        let want = translate_duckdb_to_hana_with_params(sql, "h", None, &Cdm, params);
        let got = translate_between(sql, Engine::DuckDb, Engine::Hana, &exact(&Cdm, params));
        match (got, want) {
            (Ok(got), Ok(want)) => {
                assert_eq!(got.statements, std::slice::from_ref(&want.sql), "{sql}");
                assert!(!got.terminated, "{sql}");
                assert_eq!(got.columns, Some(want.columns), "{sql}");
                assert_eq!(got.binds, want.binds, "{sql}");
                let rules: Vec<ParamRule> = got.admits.rules.iter().map(ParamRule::from).collect();
                assert_eq!(rules, want.params, "{sql}");
                assert_eq!(got.mode, Mode::Exact, "{sql}");
                // Every combination of the sample values, one per parameter.
                let mut combos: Vec<Vec<ParamValue<'_>>> = vec![Vec::new()];
                for _ in params {
                    combos = combos
                        .iter()
                        .flat_map(|c| {
                            values.iter().map(move |v| {
                                let mut c = c.clone();
                                c.push(*v);
                                c
                            })
                        })
                        .collect();
                }
                for combo in &combos {
                    assert_eq!(
                        got.admits.admits(combo),
                        want.admits(combo),
                        "{sql}: {combo:?}"
                    );
                }
                assert!(!got.admits.admits(&[ParamValue::Null; 3]), "{sql}");
            }
            (got, want) => assert_eq!(got.map(|_| ()), want.map(|_| ()), "{sql}"),
        }
    }
}

fn unsupported(construct: &str, target: &str) -> TranslateError {
    TranslateError::Unsupported {
        construct: construct.to_string(),
        target: target.to_string(),
    }
}

#[test]
fn compatible_needs_ohdsi_source() {
    let opts = Options::compatible(TranslateOptions::new());
    for (from, to) in [
        (Engine::Hana, Engine::PostgreSql),
        (Engine::DuckDb, Engine::Hana),
        (Engine::PostgreSql, Engine::DuckDb),
    ] {
        assert_eq!(
            translate_between("SELECT 1", from, to, &opts),
            Err(unsupported(
                "Compatible mode (SqlRender) reads OHDSI SQL only",
                to.name()
            )),
            "{} to {}",
            from.name(),
            to.name()
        );
    }
    // OHDSI SQL to HANA is translate's error.
    assert_eq!(
        translate_between("SELECT 1", Engine::SqlServer, Engine::Hana, &opts).map(|t| t.joined()),
        translate("SELECT 1", Engine::Hana, &TranslateOptions::new())
    );
}

#[test]
fn exact_without_catalog_is_preserving() {
    let sql = "SELECT 1 FROM DUMMY";
    let preserving = Options::preserving(TranslateOptions::new());
    let exact = Options {
        mode: Mode::Exact,
        ..preserving.clone()
    };
    let want = translate_between(sql, Engine::Hana, Engine::DuckDb, &preserving).unwrap();
    let got = translate_between(sql, Engine::Hana, Engine::DuckDb, &exact).unwrap();
    assert_eq!(got.mode, Mode::Preserving);
    assert_eq!(got.statements, want.statements);
    assert_eq!(got, want);
}

#[test]
fn exact_unknown_pair_declines() {
    let opts = Options {
        mode: Mode::Exact,
        catalog: Some(&Cdm),
        ..Options::default()
    };
    assert_eq!(
        translate_between("SELECT 1 FROM DUMMY", Engine::Hana, Engine::Oracle, &opts),
        Err(unsupported(
            "HANA to Oracle has no proven semantics (Exact)",
            "oracle"
        ))
    );
}

#[test]
fn exact_without_catalog_and_no_preserving_route_declines() {
    let opts = Options {
        mode: Mode::Exact,
        fallback: Fallback::Preserving,
        ..Options::default()
    };
    let want = Err(unsupported(
        "DuckDB input without a HANA catalog (see translate_duckdb_to_hana)",
        "hana",
    ));
    assert_eq!(
        translate_between("select 1", Engine::DuckDb, Engine::Hana, &opts),
        want
    );
    // Preserving has no route to HANA either: never polyglot's HANA output.
    let opts = Options::default();
    assert_eq!(
        translate_between("select 1", Engine::DuckDb, Engine::Hana, &opts),
        want
    );
}

#[test]
fn exact_unknown_pair_falls_back_with_fallback_preserving() {
    let opts = Options {
        mode: Mode::Exact,
        catalog: Some(&Cdm),
        fallback: Fallback::Preserving,
        ..Options::default()
    };
    let got = translate_between("SELECT 1", Engine::DuckDb, Engine::Snowflake, &opts).unwrap();
    assert_eq!(got.mode, Mode::Preserving);
    assert_eq!(got.joined(), "SELECT 1");

    let opts = Options {
        fallback: Fallback::Decline,
        ..opts
    };
    assert_eq!(
        translate_between("SELECT 1", Engine::DuckDb, Engine::Snowflake, &opts),
        Err(unsupported(
            "DuckDB to Snowflake has no proven semantics (Exact)",
            "snowflake"
        ))
    );
}

/// An engine without semantics is `Preserving` only, through polyglot; a stand-in dialect
/// (Impala reads as Hive, Netezza as PostgreSQL, IRIS as generic SQL) is not even that, in
/// either direction.
#[test]
fn engines_without_semantics_are_preserving_only() {
    for e in [
        Engine::Snowflake,
        Engine::Redshift,
        Engine::BigQuery,
        Engine::Spark,
        Engine::Hive,
        Engine::Sqlite,
    ] {
        let c = capabilities(Engine::DuckDb, e);
        assert!(!c.exact, "{}", e.name());
        assert_eq!(c.preserving, Support::Polyglot, "{}", e.name());

        let opts = Options {
            mode: Mode::Exact,
            catalog: Some(&Cdm),
            fallback: Fallback::Preserving,
            ..Options::default()
        };
        let got = translate_between("SELECT 1", Engine::DuckDb, e, &opts).unwrap();
        assert_eq!(got.mode, Mode::Preserving, "{}", e.name());
    }
    for e in [Engine::Impala, Engine::Netezza, Engine::Iris] {
        for (from, to) in [(Engine::DuckDb, e), (e, Engine::DuckDb)] {
            let c = capabilities(from, to);
            assert!(!c.exact, "{} to {}", from.name(), to.name());
            assert_eq!(
                c.preserving,
                Support::No,
                "{} to {}",
                from.name(),
                to.name()
            );
        }
    }
    let opts = Options {
        mode: Mode::Exact,
        catalog: Some(&Cdm),
        fallback: Fallback::Decline,
        ..Options::default()
    };
    assert_eq!(
        translate_between("SELECT 1", Engine::DuckDb, Engine::Snowflake, &opts),
        Err(unsupported(
            "DuckDB to Snowflake has no proven semantics (Exact)",
            "snowflake"
        ))
    );
}

#[test]
fn options_have_one_param_style() {
    let o = TranslateOptions::new().with_param_style(ParamStyle::Dollar);
    assert_eq!(
        Options::compatible(o.clone()).param_style,
        ParamStyle::Dollar
    );
    assert_eq!(Options::preserving(o).param_style, ParamStyle::Dollar);
    assert_eq!(Options::default().param_style, ParamStyle::Question);
}

#[test]
fn capabilities_follow_the_routes() {
    let caps = |compatible, preserving, exact| (compatible, preserving, exact);
    let capabilities = |from, to| {
        let c: Capabilities = capabilities(from, to);
        (c.compatible, c.preserving, c.exact)
    };
    assert_eq!(
        capabilities(Engine::SqlServer, Engine::PostgreSql),
        caps(true, Support::No, false)
    );
    assert_eq!(
        capabilities(Engine::Hana, Engine::Oracle),
        caps(false, Support::No, false)
    );
    assert_eq!(
        capabilities(Engine::Hana, Engine::DuckDb),
        caps(false, Support::Verified, true)
    );
    assert_eq!(
        capabilities(Engine::DuckDb, Engine::Hana),
        caps(false, Support::No, true)
    );
    assert_eq!(
        capabilities(Engine::DuckDb, Engine::Snowflake),
        caps(false, Support::Polyglot, false)
    );
    assert_eq!(
        capabilities(Engine::SqlServer, Engine::Hana),
        caps(false, Support::No, false)
    );
    assert_eq!(
        capabilities(Engine::DuckDb, Engine::Iris),
        caps(false, Support::No, false)
    );
}

/// HANA input never goes to plain polyglot: to a target without verified mappings it is
/// `translate_from`'s error, its `?` and `$$NAME$$` protected as there.
#[test]
fn hana_preserving_never_goes_to_polyglot() {
    let sql = "SELECT * FROM $$SCHEMA$$.person WHERE person_id = ?";
    let opts = TranslateOptions::new().with_schema_placeholder("SCHEMA", "cdm");
    let want = translate_from(sql, "hana", "oracle", &opts);
    assert!(want.is_err(), "{want:?}");
    let got = translate_between(
        sql,
        Engine::Hana,
        Engine::Oracle,
        &Options::preserving(opts.clone()),
    )
    .map(|t| t.joined());
    assert_eq!(got, want);
    // Blank input translates there too.
    assert_eq!(
        translate_between(
            "",
            Engine::Hana,
            Engine::Oracle,
            &Options::preserving(opts.clone())
        )
        .map(|t| t.joined()),
        translate_from("", "hana", "oracle", &opts)
    );
}

/// polyglot's Preserving route honours no parameter option: a parameter in the input (it would
/// come out as polyglot spells it, whatever `param_style` says), parameter types and
/// SqlRender's options are declined, naming the option.
#[test]
fn polyglot_route_declines_what_it_cannot_honour() {
    let plain = |sql: &str, opts: &Options<'_>| {
        translate_between(sql, Engine::DuckDb, Engine::Snowflake, opts).map(|t| t.joined())
    };
    let parameter = Err(unsupported(
        "a parameter on polyglot's Preserving route (it cannot write Options::param_style)",
        "snowflake",
    ));
    for sql in [
        "SELECT a FROM t WHERE b = $1",
        "SELECT a FROM t WHERE b = ?",
    ] {
        assert_eq!(plain(sql, &Options::default()), parameter, "{sql}");
        let dollar = Options {
            param_style: ParamStyle::Dollar,
            ..Options::default()
        };
        assert_eq!(plain(sql, &dollar), parameter, "{sql}");
    }
    let typed = Options {
        params: vec![NType::from(DuckDbParamType::Integer)],
        ..Options::default()
    };
    assert_eq!(
        plain("SELECT a FROM t", &typed),
        Err(unsupported(
            "Options::params on polyglot's Preserving route (it takes no parameter types)",
            "snowflake",
        ))
    );
    let sqlrender = Options::preserving(TranslateOptions::new().with_session_id("abcdefgh"));
    assert_eq!(
        plain("SELECT a FROM t", &sqlrender),
        Err(unsupported(
            "Options::sqlrender on polyglot's Preserving route (SqlRender's options apply to \
             OHDSI SQL and HANA input only)",
            "snowflake",
        ))
    );
    // Without a parameter, the style is honoured trivially; SqlRender's copy of it is not an
    // option of its own.
    let want = plain("SELECT a FROM t", &Options::default());
    assert!(want.is_ok(), "{want:?}");
    let style = Options::preserving(TranslateOptions::new().with_param_style(ParamStyle::Dollar));
    assert_eq!(plain("SELECT a FROM t", &style), want);
}

/// Exact writes each parameter as `?` (with `binds`): another style is declined, not ignored.
#[test]
fn exact_declines_a_param_style_it_cannot_write() {
    let sql = "select person_id from h.cdm.person where person_id = $1";
    let want = Err(unsupported(
        "Options::param_style other than Question in Exact mode (it writes each parameter as \
         `?`, with Translated::binds)",
        "hana",
    ));
    for fallback in [Fallback::Decline, Fallback::Preserving] {
        let opts = Options {
            param_style: ParamStyle::Dollar,
            fallback,
            ..exact(&Cdm, &[DuckDbParamType::BigInt])
        };
        assert_eq!(
            translate_between(sql, Engine::DuckDb, Engine::Hana, &opts),
            want
        );
    }
    // Question is what it writes.
    assert!(translate_between(
        sql,
        Engine::DuckDb,
        Engine::Hana,
        &exact(&Cdm, &[DuckDbParamType::BigInt])
    )
    .is_ok());
}

/// `Options::params` is read by Exact only: OHDSI SQL has no positional parameters, and HANA
/// input takes the types of its `?` from SqlRender's `param_types`.
#[test]
fn params_outside_exact_are_declined() {
    let params = vec![NType::from(DuckDbParamType::Integer)];
    let compatible = Options {
        params: params.clone(),
        ..Options::compatible(TranslateOptions::new())
    };
    assert_eq!(
        translate_between(
            "SELECT 1",
            Engine::SqlServer,
            Engine::PostgreSql,
            &compatible
        ),
        Err(unsupported(
            "Options::params with OHDSI SQL (it has no positional parameters)",
            "postgresql",
        ))
    );
    let preserving = Options {
        params,
        ..Options::preserving(TranslateOptions::new())
    };
    assert_eq!(
        translate_between(
            "SELECT 1 FROM DUMMY WHERE 1 = ?",
            Engine::Hana,
            Engine::PostgreSql,
            &preserving
        ),
        Err(unsupported(
            "Options::params with HANA input (the types of its `?` parameters are \
             Options::sqlrender's param_types)",
            "postgresql",
        ))
    );
}

/// Exact reads none of SqlRender's options: setting one is declined, not ignored (its
/// `param_style` copy aside, which no mode reads).
#[test]
fn exact_declines_sqlrender_options() {
    let sql = "select person_id from h.cdm.person";
    let set = Options {
        sqlrender: TranslateOptions::new().with_session_id("abcdefgh"),
        ..exact(&Cdm, &[])
    };
    assert_eq!(
        translate_between(sql, Engine::DuckDb, Engine::Hana, &set),
        Err(unsupported(
            "Options::sqlrender in Exact mode (SqlRender's options apply to OHDSI SQL and HANA \
             input only)",
            "hana",
        ))
    );
    let style_only = Options {
        sqlrender: TranslateOptions::new().with_param_style(ParamStyle::Dollar),
        ..exact(&Cdm, &[])
    };
    assert!(translate_between(sql, Engine::DuckDb, Engine::Hana, &style_only).is_ok());
}

/// The test catalog as DuckDB's tables of the same names (the target): each column of DuckDB's
/// name of its type, and of its HANA type on HANA (the source, which reads its own table).
struct DuckDbCdm;

/// DuckDB's name of the type of a column of the test catalog's HANA type `hana`.
fn duckdb_type(hana: &str) -> &str {
    match hana {
        "NVARCHAR" | "VARCHAR" | "CHAR" => "VARCHAR",
        "DECIMAL" => "DECIMAL(38,10)",
        other => other,
    }
}

impl sqlrender_core::engine::Catalog for DuckDbCdm {
    fn schema(&self, name: &str) -> Option<String> {
        sqlrender_core::engine::Catalog::schema(&Cdm, name)
    }

    fn table(&self, schema: &str, name: &str) -> Option<sqlrender_core::engine::Table> {
        let mut table = sqlrender_core::engine::Catalog::table(&Cdm, schema, name)?;
        for c in &mut table.columns {
            c.source_type = column_type(Engine::Hana, &c.target_type);
            c.target_type = duckdb_type(&c.target_type).to_string();
        }
        Some(table)
    }
}

/// Exact HANA → DuckDB, the pair's rules derived from both engines' semantics: a `?` written
/// `$1` (bound to the first parameter), HANA's `NULL`s first made explicit, and what HANA's
/// facts leave unverified (the order of text, `LOWER`) declined.
#[test]
fn hana_to_duckdb_exact() {
    let opts = Options {
        mode: Mode::Exact,
        catalog: Some(&DuckDbCdm),
        names: NameScope {
            catalog_alias: None,
            default_schema: Some("CDM".to_string()),
        },
        params: vec![NType::Int {
            bits: 32,
            signed: true,
        }],
        param_style: ParamStyle::Dollar,
        ..Options::default()
    };
    let sql =
        r#"SELECT "PERSON_ID" FROM "CDM"."PERSON" WHERE "YEAR_OF_BIRTH" > ? ORDER BY "PERSON_ID""#;
    let t = translate_between(sql, Engine::Hana, Engine::DuckDb, &opts)
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(t.mode, Mode::Exact);
    assert_eq!(t.binds, [0]);
    let out = t.joined();
    assert!(out.contains("$1"), "{out}");
    assert!(out.contains("NULLS FIRST"), "{out}");

    let declined = |sql: &str| match translate_between(sql, Engine::Hana, Engine::DuckDb, &opts) {
        Err(TranslateError::Unsupported { construct, .. }) => construct,
        other => panic!("{sql}: {other:?}"),
    };
    let construct =
        declined(r#"SELECT "CONCEPT_CODE" FROM "CDM"."CONCEPT" ORDER BY "CONCEPT_CODE""#);
    assert!(construct.starts_with("HANA ORDER BY Text"), "{construct}");
    // HANA's LOWER is not DuckDB's beyond ASCII (the case-mapping override).
    declined(r#"SELECT LOWER("CONCEPT_CODE") FROM "CDM"."CONCEPT""#);
}

/// Schema `probe` with `texts(s)`, `nums(a)` and `events(d)` as PostgreSQL's, SQL Server's or
/// Oracle's catalog gives them (DuckDB's for a DuckDB target), each column of its own type on
/// the source engine `from`.
struct ProbeTables {
    from: Engine,
    to: Engine,
}

impl sqlrender_core::engine::Catalog for ProbeTables {
    fn schema(&self, name: &str) -> Option<String> {
        name.eq_ignore_ascii_case("probe")
            .then(|| "probe".to_string())
    }

    fn table(&self, schema: &str, name: &str) -> Option<sqlrender_core::engine::Table> {
        if schema != "probe" {
            return None;
        }
        // (column, PostgreSQL's type, SQL Server's type, Oracle's type, DuckDB's type). Oracle's
        // `NUMBER(9,0)` holds only values of DuckDB's `INTEGER` (as the probes' seed).
        let (table, column, postgresql, sqlserver, oracle, duckdb) =
            match name.to_ascii_lowercase().as_str() {
                "texts" => (
                    "texts",
                    "s",
                    "character varying",
                    "nvarchar(50)",
                    "VARCHAR2(50)",
                    "VARCHAR",
                ),
                "nums" => ("nums", "a", "integer", "int", "NUMBER(9,0)", "INTEGER"),
                "events" => ("events", "d", "date", "date", "DATE", "DATE"),
                _ => return None,
            };
        let spelled = |e: Engine| match e {
            Engine::PostgreSql => postgresql,
            Engine::SqlServer => sqlserver,
            Engine::Oracle => oracle,
            _ => duckdb,
        };
        Some(sqlrender_core::engine::Table {
            name: table.to_string(),
            columns: vec![sqlrender_core::engine::Column {
                name: column.to_string(),
                target_type: spelled(self.to).to_string(),
                source_type: column_type(self.from, spelled(self.from)),
            }],
        })
    }
}

/// Exact `from` → `to` over [`ProbeTables`], natively, the session schema `probe` (as the
/// probes run: a table `probe.t` is read in it), parameters written `$n` (`?` for SQL Server
/// and Oracle, which read no `$n`).
fn between(sql: &str, from: Engine, to: Engine) -> Result<String, TranslateError> {
    let catalog = ProbeTables { from, to };
    let opts = Options {
        mode: Mode::Exact,
        catalog: Some(&catalog),
        names: NameScope {
            catalog_alias: None,
            default_schema: Some("probe".to_string()),
        },
        param_style: if matches!(to, Engine::SqlServer | Engine::Oracle) {
            ParamStyle::Question
        } else {
            ParamStyle::Dollar
        },
        ..Options::default()
    };
    translate_between(sql, from, to, &opts).map(|t| {
        assert_eq!(t.mode, Mode::Exact, "{sql}");
        t.joined()
    })
}

/// DuckDB orders text by code point; PostgreSQL's default collation does not, but `COLLATE
/// "C"` does (`Rewrite::Collate`). Ascending, both engines sort `NULL` last: no `NULLS`
/// clause is written (PostgreSQL's writer leaves out the `NULLS LAST` it sorts by anyway, as
/// the probe `order-text` shows).
#[test]
fn duckdb_to_postgres_orders_text_by_code_point() {
    let sql = between(
        "SELECT s FROM probe.texts ORDER BY s",
        Engine::DuckDb,
        Engine::PostgreSql,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    assert!(sql.contains(r#"COLLATE "C""#), "{sql}");
    assert!(!sql.contains("NULLS"), "{sql}");
}

/// Descending, DuckDB sorts `NULL` last and PostgreSQL first: the source's order is written.
#[test]
fn duckdb_to_postgres_desc_nulls_explicit() {
    let sql = between(
        "SELECT s FROM probe.texts ORDER BY s DESC",
        Engine::DuckDb,
        Engine::PostgreSql,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    assert!(sql.contains("DESC NULLS LAST"), "{sql}");
}

/// DuckDB divides integers as `DOUBLE`s, PostgreSQL truncates: both operands are cast
/// (`Rewrite::CastDst`).
#[test]
fn duckdb_to_postgres_divides_as_double() {
    let sql = between(
        "SELECT a / 2 AS q FROM probe.nums",
        Engine::DuckDb,
        Engine::PostgreSql,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    assert!(sql.contains("CAST("), "{sql}");
    assert!(sql.contains("AS DOUBLE PRECISION)"), "{sql}");
}

/// PostgreSQL averages integers as a `NUMERIC`, DuckDB as a `DOUBLE` quotient: no rewrite
/// gives PostgreSQL's average on DuckDB, so it is declined.
#[test]
fn postgres_to_duckdb_avg_is_exact() {
    match between(
        "SELECT avg(a) AS m FROM probe.nums",
        Engine::PostgreSql,
        Engine::DuckDb,
    ) {
        Err(TranslateError::Unsupported { construct, target }) => {
            assert_eq!(target, "duckdb");
            assert!(construct.to_lowercase().contains("avg"), "{construct}");
        }
        other => panic!("{other:?}"),
    }
}

/// The pairs among DuckDB, HANA and PostgreSQL are proven (`Exact`).
#[test]
fn capabilities_of_the_postgres_pairs() {
    for (from, to) in [
        (Engine::PostgreSql, Engine::Hana),
        (Engine::Hana, Engine::PostgreSql),
        (Engine::DuckDb, Engine::PostgreSql),
        (Engine::PostgreSql, Engine::DuckDb),
    ] {
        let c = capabilities(from, to);
        assert!(c.exact, "{} to {}", from.name(), to.name());
        assert!(!c.constructs.is_empty(), "{} to {}", from.name(), to.name());
    }
    assert!(capabilities(Engine::PostgreSql, Engine::Hana).exact);
}

/// SQL Server compares text ignoring case and trailing spaces (`SQL_Latin1_General_CP1_CI_AS`),
/// DuckDB by its bytes: a text equality declines both ways.
#[test]
fn sqlserver_text_equality_declines() {
    for (from, to) in [
        (Engine::DuckDb, Engine::SqlServer),
        (Engine::SqlServer, Engine::DuckDb),
    ] {
        match between("SELECT s FROM probe.texts WHERE s = 'apple'", from, to) {
            Err(TranslateError::Unsupported { target, .. }) => assert_eq!(target, to.name()),
            other => panic!("{} to {}: {other:?}", from.name(), to.name()),
        }
    }
}

/// DuckDB divides integers as `DOUBLE`s, SQL Server truncates: both operands are cast to SQL
/// Server's `FLOAT` (`Rewrite::CastDst`).
#[test]
fn duckdb_to_sqlserver_divides_as_double() {
    let sql = between(
        "SELECT a / 2 AS q FROM probe.nums",
        Engine::DuckDb,
        Engine::SqlServer,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    assert!(sql.contains("AS FLOAT)"), "{sql}");
}

/// Ascending, DuckDB sorts `NULL` last and SQL Server first, and SQL Server reads no `NULLS
/// FIRST` or `NULLS LAST`: no `NULLS` clause is ever written, and the order declines, naming
/// the `NULL` order (a `CASE WHEN a IS NULL` sort key is not proven). Descending, both sort
/// `NULL` last: the order is written as it is.
#[test]
fn duckdb_to_sqlserver_nulls_explicit() {
    match between(
        "SELECT a FROM probe.nums ORDER BY a",
        Engine::DuckDb,
        Engine::SqlServer,
    ) {
        Err(TranslateError::Unsupported { construct, target }) => {
            assert_eq!(target, Engine::SqlServer.name());
            assert!(construct.contains("NULLs last"), "{construct}");
            assert!(
                construct.contains("NULLS FIRST or NULLS LAST"),
                "{construct}"
            );
        }
        other => panic!("{other:?}"),
    }
    let desc = between(
        "SELECT a FROM probe.nums ORDER BY a DESC",
        Engine::DuckDb,
        Engine::SqlServer,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    assert!(desc.contains("DESC"), "{desc}");
    assert!(!desc.contains("NULLS"), "{desc}");
}

/// DuckDB and SQL Server translate both ways (`Exact`), where polyglot's T-SQL dialect is
/// built; SQL Server's default route stays Compatible (OHDSI SQL).
#[test]
fn capabilities_of_the_sqlserver_pairs() {
    for (from, to) in [
        (Engine::DuckDb, Engine::SqlServer),
        (Engine::SqlServer, Engine::DuckDb),
    ] {
        let c = capabilities(from, to);
        assert!(c.exact, "{} to {}", from.name(), to.name());
        assert!(!c.constructs.is_empty(), "{} to {}", from.name(), to.name());
    }
    assert!(capabilities(Engine::SqlServer, Engine::DuckDb).compatible);
}

/// Oracle's `DATE` holds a time of day: a timestamp of 0 fractional digits, which neither
/// direction returns as DuckDB's `DATE` (a target `DATE` of Oracle's may hold a time; a source
/// timestamp is no DuckDB `DATE`).
#[test]
fn oracle_date_is_a_timestamp() {
    assert_eq!(
        column_type(Engine::Oracle, "DATE"),
        Some(NType::Timestamp { frac_digits: 0 })
    );
    assert_eq!(column_type(Engine::DuckDb, "DATE"), Some(NType::Date));
    for (from, to) in [
        (Engine::DuckDb, Engine::Oracle),
        (Engine::Oracle, Engine::DuckDb),
    ] {
        // A `*` returns the column as a named item does (`Pair::star_column`).
        for sql in ["SELECT d FROM probe.events", "SELECT * FROM probe.events"] {
            match between(sql, from, to) {
                Err(TranslateError::Unsupported { target, .. }) => assert_eq!(target, to.name()),
                other => panic!("{} to {}: {sql}: {other:?}", from.name(), to.name()),
            }
        }
    }
}

/// Descending, DuckDB sorts `NULL` last and Oracle first: the order says `NULLS LAST` on
/// Oracle (`Rewrite::NullsExplicit`).
#[test]
fn duckdb_to_oracle_nulls_explicit() {
    let sql = between(
        "SELECT a FROM probe.nums ORDER BY a DESC",
        Engine::DuckDb,
        Engine::Oracle,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    assert!(sql.contains("DESC NULLS LAST"), "{sql}");
}

/// DuckDB and Oracle translate both ways (`Exact`), where polyglot's Oracle dialect is built;
/// Oracle has no Compatible route (OHDSI SQL is SQL Server's).
#[test]
fn capabilities_of_the_oracle_pairs() {
    for (from, to) in [
        (Engine::DuckDb, Engine::Oracle),
        (Engine::Oracle, Engine::DuckDb),
    ] {
        let c = capabilities(from, to);
        assert!(c.exact, "{} to {}", from.name(), to.name());
        assert!(!c.constructs.is_empty(), "{} to {}", from.name(), to.name());
    }
    assert!(!capabilities(Engine::Oracle, Engine::DuckDb).compatible);
}

/// Oracle reads the empty text `''` as `NULL`: a text column, and the literal `''`, decline both
/// ways, naming why.
#[test]
fn oracle_empty_string_is_declined_in_exact() {
    for (from, to) in [
        (Engine::DuckDb, Engine::Oracle),
        (Engine::Oracle, Engine::DuckDb),
    ] {
        for sql in [
            "SELECT s FROM probe.texts",
            "SELECT count(*) AS n FROM probe.nums WHERE '' IS NULL",
        ] {
            match between(sql, from, to) {
                Err(TranslateError::Unsupported { construct, target }) => {
                    assert_eq!(target, to.name());
                    assert!(construct.contains("reads '' as NULL"), "{sql}: {construct}");
                }
                other => panic!("{} to {}, {sql}: {other:?}", from.name(), to.name()),
            }
        }
    }
}
