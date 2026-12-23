//! Tests of the Exact walker (`ast::exact`) against pair rules. Outside the walker's
//! directory: they name the engines, which the walker never does (`tests/structure.rs`).
//! The probes' decline messages are pinned by the probe snapshot
//! (`fixtures/duckdb_to_hana/snapshot.txt`) and the probe runner's expectations. Each test
//! runs where the engines it names are built (their `engine-*` features).

#[cfg(all(feature = "engine-duckdb", feature = "engine-hana"))]
mod pair_rules {
    use super::super::build::{both, int, FLOAT64};
    use super::super::expr::{average, quotient, Average};
    use crate::engine::rules::{pair, Pair};
    use crate::engine::types::{views, NType, Operand, Typed};
    use crate::engine::Engine;

    fn of(from: Engine, to: Engine) -> Pair {
        pair(from, to, &views::TREX_HANA_SCAN).expect("both have semantics")
    }

    /// A HANA `TINYINT` as DuckDB sees it through the view (a `SMALLINT`).
    fn tinyint() -> Operand {
        Operand::Typed(Typed {
            src: int(16),
            dst: NType::Int {
                bits: 8,
                signed: false,
            },
            cast_dst: None,
        })
    }

    /// `/` of integers follows the engines' `int_div` facts: DuckDB → HANA by a positive
    /// literal casts as DuckDB divides (a `DOUBLE`); HANA's integer division is unverified, so
    /// HANA → DuckDB declines; DuckDB → DuckDB agrees as written.
    #[test]
    fn integer_division_follows_the_facts() {
        let i = both(int(32));
        let duckdb_hana = of(Engine::DuckDb, Engine::Hana);
        assert_eq!(quotient(&duckdb_hana, &i, &i, true), Ok(both(FLOAT64)));
        assert_eq!(
            quotient(&duckdb_hana, &tinyint(), &i, true),
            Ok(both(FLOAT64))
        );
        assert_eq!(
            quotient(&duckdb_hana, &i, &i, false),
            Err(duckdb_hana.divide_message())
        );
        let hana_duckdb = of(Engine::Hana, Engine::DuckDb);
        let declined = quotient(&hana_duckdb, &i, &i, true).expect_err("unverified");
        assert!(
            declined.contains("divide integers differently"),
            "{declined}"
        );
        let duckdb_duckdb = of(Engine::DuckDb, Engine::DuckDb);
        assert_eq!(quotient(&duckdb_duckdb, &i, &i, false), Ok(both(FLOAT64)));
        assert_eq!(
            quotient(&duckdb_duckdb, &both(FLOAT64), &i, false),
            Ok(both(FLOAT64))
        );
    }

    /// `avg` of an integer follows the engines' `avg_int` facts: DuckDB → HANA as DuckDB
    /// averages (sum over count); HANA's average is unverified, so HANA → DuckDB declines;
    /// DuckDB → DuckDB as written.
    #[test]
    fn integer_average_follows_the_facts() {
        let i = both(int(32));
        assert_eq!(
            average(&of(Engine::DuckDb, Engine::Hana), &i),
            Some(Average::SumOverCount)
        );
        assert_eq!(average(&of(Engine::Hana, Engine::DuckDb), &i), None);
        assert_eq!(
            average(&of(Engine::DuckDb, Engine::DuckDb), &i),
            Some(Average::AsWritten(both(FLOAT64)))
        );
        assert_eq!(average(&of(Engine::DuckDb, Engine::Hana), &tinyint()), None);
    }

    /// The walker keeps a regular expression match as the source writes it, which only a pair
    /// polyglot spells (`ExactTo::regex`) may: every proven pair whose rules agree on a
    /// portable pattern has the flag (so a pair given a flavour that agrees cannot reach a
    /// target that reads the call otherwise), and the pairs that have it are the ones
    /// polyglot's `normalize_pair` rewrites.
    #[test]
    fn regex_pairs_follow_the_table() {
        use crate::ast::engines;
        let mut spelled = Vec::new();
        for from in [
            Engine::DuckDb,
            Engine::PostgreSql,
            Engine::SqlServer,
            Engine::Oracle,
            Engine::Hana,
        ] {
            let Some(side) = engines::source_side(from) else {
                continue;
            };
            for exact in side.exact_to {
                let view = if exact.view == views::NATIVE.name {
                    &views::NATIVE
                } else {
                    &views::TREX_HANA_SCAN
                };
                let Some(rules) = pair(from, exact.to, view) else {
                    continue;
                };
                let agrees = [false, true]
                    .into_iter()
                    .any(|ci| rules.regex("diab", ci).agrees());
                assert!(
                    !agrees || exact.regex,
                    "{from:?} to {:?}: the rules agree on a pattern, but the pair has no spelling",
                    exact.to
                );
                if exact.regex {
                    spelled.push((from, exact.to));
                }
            }
        }
        assert_eq!(
            spelled,
            [
                (Engine::DuckDb, Engine::Hana),
                (Engine::Hana, Engine::DuckDb),
                (Engine::Hana, Engine::TrexDb),
            ]
        );
    }

    /// The checked constructs follow the facts: DuckDB → HANA checks on HANA (`\z`,
    /// `LIKE_REGEXPR`, a cast of `'x…'` that fails); HANA → DuckDB has no such failure on
    /// record for DuckDB, so none is checked there.
    #[test]
    fn checked_constructs_follow_the_facts() {
        let text = || {
            both(NType::Text {
                max_units: None,
                fixed: false,
            })
        };
        let duckdb_hana = of(Engine::DuckDb, Engine::Hana);
        let check = duckdb_hana.text_check().expect("HANA checks text");
        assert_eq!(check.end, "\\z");
        assert_eq!(
            duckdb_hana.checked_text_to_int(&text(), &int(32)),
            Some(check)
        );
        assert_eq!(
            duckdb_hana.checked_text_to_int(&text(), &int(64)),
            Some(check)
        );
        assert_eq!(
            duckdb_hana.checked_text_to_int(&both(int(32)), &int(32)),
            None
        );
        assert_eq!(duckdb_hana.checked_text_order(&text()), Some(check));
        assert_eq!(duckdb_hana.checked_text_order(&both(int(32))), None);
        assert_eq!(duckdb_hana.checked_lower(), Some(check));
        assert_eq!(duckdb_hana.checked_concat(), Some(5000));
        assert_eq!(duckdb_hana.checked_division(), Some(1 << 53));
        assert!(duckdb_hana.comma_groups_joins());
        assert!(duckdb_hana.caller_casts_output());
        let hana_duckdb = of(Engine::Hana, Engine::DuckDb);
        assert_eq!(hana_duckdb.text_check(), None);
        assert_eq!(hana_duckdb.checked_text_to_int(&text(), &int(32)), None);
        assert_eq!(hana_duckdb.checked_lower(), None);
        assert_eq!(hana_duckdb.checked_concat(), None);
        assert_eq!(hana_duckdb.checked_division(), None);
        assert!(!hana_duckdb.comma_groups_joins());
        // Read natively, a target error is the caller's error: nothing is checked.
        let native = pair(Engine::DuckDb, Engine::Hana, &views::NATIVE).expect("semantics");
        assert!(!native.caller_casts_output());
        assert_eq!(native.text_check(), None);
        assert_eq!(native.checked_text_to_int(&text(), &int(32)), None);
        assert_eq!(native.checked_text_order(&text()), None);
        assert_eq!(native.checked_lower(), None);
        assert_eq!(native.checked_concat(), None);
        assert_eq!(native.checked_division(), None);
    }
}

/// The gaps HANA → DuckDB found in the walker and its stages (each test named after its gap),
/// run on the walker directly with a plan of the pair, the target's catalog holding the
/// source's types. Every gap names DuckDB.
#[cfg(feature = "engine-duckdb")]
mod gaps {
    use crate::ast::engines;
    use crate::ast::pipeline::{Plan, Stages};
    use crate::engine::{
        Catalog, Column, Engine, Mode, NType, NameScope, Options, ParamStyle, Table,
    };
    use crate::error::TranslateError;

    /// Schema `CDM` (DuckDB's `cdm`) with `PERSON(PERSON_ID BIGINT, YEAR_OF_BIRTH INTEGER)` and
    /// `EVENTS(ID INTEGER, S VARCHAR, D DATE)`, `SMALL(TI UTINYINT)` (HANA's `TINYINT`), the
    /// source's types the same, `CODES(CODE)`: an `INTEGER` on the target that the source
    /// holds as text, and `DATED(D)`: a `TIMESTAMP` on the target that the source holds as a
    /// `DATE`.
    struct Cdm;

    impl Catalog for Cdm {
        fn schema(&self, name: &str) -> Option<String> {
            name.eq_ignore_ascii_case("cdm").then(|| "cdm".to_string())
        }

        fn table(&self, schema: &str, name: &str) -> Option<Table> {
            let column = |name: &str, target: &str, source: NType| Column {
                name: name.to_string(),
                target_type: target.to_string(),
                source_type: Some(source),
            };
            let int = |bits| NType::Int { bits, signed: true };
            if schema != "cdm" {
                return None;
            }
            if name.eq_ignore_ascii_case("person") {
                Some(Table {
                    name: "person".to_string(),
                    columns: vec![
                        column("person_id", "BIGINT", int(64)),
                        column("year_of_birth", "INTEGER", int(32)),
                    ],
                })
            } else if name.eq_ignore_ascii_case("events") {
                let text = NType::Text {
                    max_units: None,
                    fixed: false,
                };
                Some(Table {
                    name: "events".to_string(),
                    columns: vec![
                        column("id", "INTEGER", int(32)),
                        column("s", "VARCHAR", text),
                        column("d", "DATE", NType::Date),
                    ],
                })
            } else if name.eq_ignore_ascii_case("small") {
                Some(Table {
                    name: "small".to_string(),
                    columns: vec![column(
                        "ti",
                        "UTINYINT",
                        NType::Int {
                            bits: 8,
                            signed: false,
                        },
                    )],
                })
            } else if name.eq_ignore_ascii_case("dated") {
                Some(Table {
                    name: "dated".to_string(),
                    columns: vec![column("d", "TIMESTAMP", NType::Date)],
                })
            } else if name.eq_ignore_ascii_case("codes") {
                Some(Table {
                    name: "codes".to_string(),
                    columns: vec![column(
                        "code",
                        "INTEGER",
                        NType::Text {
                            max_units: None,
                            fixed: false,
                        },
                    )],
                })
            } else {
                None
            }
        }
    }

    /// The Exact plan of HANA → DuckDB.
    #[cfg(feature = "engine-hana")]
    fn plan() -> Plan {
        plan_of(Engine::Hana, Engine::DuckDb)
    }

    /// The Exact plan of `from` → `to`.
    fn plan_of(from: Engine, to: Engine) -> Plan {
        Plan {
            from: engines::profile(from),
            to: engines::profile(to),
            engines: (from, to),
            mode: Mode::Exact,
            stages: Stages::direct(),
        }
    }

    /// Exact options over [`Cdm`], HANA's session schema `CDM`, one `INTEGER` parameter.
    fn options(style: ParamStyle) -> Options<'static> {
        Options {
            mode: Mode::Exact,
            catalog: Some(&Cdm),
            names: NameScope {
                catalog_alias: None,
                default_schema: Some("CDM".to_string()),
            },
            params: vec![NType::Int {
                bits: 32,
                signed: true,
            }],
            param_style: style,
            ..Options::default()
        }
    }

    #[cfg(feature = "engine-hana")]
    const BY_YEAR: &str =
        r#"SELECT "PERSON_ID" FROM "CDM"."PERSON" WHERE "YEAR_OF_BIRTH" > ? ORDER BY "PERSON_ID""#;

    #[cfg(feature = "engine-hana")]
    fn walked(sql: &str, style: ParamStyle) -> Result<crate::engine::Translated, TranslateError> {
        super::super::translate(sql, &plan(), &options(style))
    }

    /// HANA numbers its `?` in the order they appear: each is protected as `$n` before the
    /// reader, and bound to its parameter.
    #[cfg(feature = "engine-hana")]
    #[test]
    fn gap_question_parameters() {
        let t = walked(BY_YEAR, ParamStyle::Question).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(t.binds, [0]);
        assert!(t.statements[0].contains('?'), "{:?}", t.statements);
    }

    /// A target that reads `$n` gets each parameter written `$k`, numbered in order.
    #[cfg(feature = "engine-hana")]
    #[test]
    fn gap_dollar_output() {
        let t = walked(BY_YEAR, ParamStyle::Dollar).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(t.binds, [0]);
        let sql = &t.statements[0];
        assert!(sql.contains("$1") && !sql.contains('?'), "{sql}");
    }

    /// The source's own type of a column (the catalog's `source_type`) is the one the rules
    /// read: text compared with an integer declines, though the target's column is an integer
    /// (the column is not selected: returned, it declines first as a select-list item).
    #[cfg(feature = "engine-hana")]
    #[test]
    fn gap_catalog_source_types() {
        let compared = walked(
            r#"SELECT COUNT(*) FROM "CDM"."CODES" WHERE "CODE" = 1"#,
            ParamStyle::Question,
        );
        assert!(
            matches!(&compared, Err(TranslateError::Unsupported { construct, .. })
                if construct.contains("comparison")),
            "{compared:?}"
        );
    }

    /// The engine API runs the Exact stages for HANA → DuckDB (no longer DuckDB → HANA only),
    /// under the native view, with the source types the catalog gives.
    #[cfg(feature = "engine-hana")]
    #[test]
    fn gap_exact_pairs() {
        let t = crate::engine::translate(
            BY_YEAR,
            Engine::Hana,
            Engine::DuckDb,
            &options(ParamStyle::Dollar),
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(t.mode, Mode::Exact);
        assert_eq!(t.binds, [0]);
    }

    /// How the source reads a select-list alias is HANA's, not DuckDB's: in `ORDER BY` the
    /// alias first also inside an expression (`alias-order-by-expression-shadow`), an error
    /// where a column of `*` has its name too (`alias-order-by-star`), and none in `GROUP BY`
    /// (`alias-group-by-alias`). The walker writes DuckDB's readings only: the others decline;
    /// a bare `ORDER BY` alias, read alike, translates.
    #[cfg(feature = "engine-hana")]
    #[test]
    fn gap_alias_readings() {
        for sql in [
            r#"SELECT "PERSON_ID", CAST("YEAR_OF_BIRTH" AS BIGINT) AS "YEAR_OF_BIRTH" FROM "CDM"."PERSON" ORDER BY "YEAR_OF_BIRTH" + 0"#,
            r#"SELECT *, CAST("YEAR_OF_BIRTH" AS BIGINT) AS "YEAR_OF_BIRTH" FROM "CDM"."PERSON" ORDER BY "YEAR_OF_BIRTH""#,
            r#"SELECT CAST("YEAR_OF_BIRTH" AS BIGINT) AS "Z", COUNT(*) FROM "CDM"."PERSON" GROUP BY "Z""#,
        ] {
            match walked(sql, ParamStyle::Question) {
                Err(TranslateError::Unsupported { construct, .. }) => {
                    assert!(
                        construct.contains("select-list alias"),
                        "{sql}: {construct}"
                    )
                }
                other => panic!("{sql}: {other:?}"),
            }
        }
        let bare = r#"SELECT "PERSON_ID", "YEAR_OF_BIRTH" AS "Y" FROM "CDM"."PERSON" ORDER BY "Y""#;
        walked(bare, ParamStyle::Question).unwrap_or_else(|e| panic!("{bare}: {e:?}"));
    }

    /// HANA's reader keeps a `CAST` to `INTEGER` (`param-int-edges`), `BIGINT`, `TINYINT`
    /// or `NVARCHAR(n)` in HANA's own spelling: read by HANA's type facts and written as the
    /// common type, a text only with a size that holds the operand's text whole (a narrowing
    /// one, such as to `SMALLINT`, declines: `gap_integer_overflow`).
    #[cfg(feature = "engine-hana")]
    #[test]
    fn gap_cast_types() {
        let cast = r#"SELECT "PERSON_ID", CAST(? AS INTEGER) AS "MN", CAST("YEAR_OF_BIRTH" AS BIGINT) AS "S" FROM "CDM"."PERSON""#;
        let t = walked(cast, ParamStyle::Question).unwrap_or_else(|e| panic!("{cast}: {e:?}"));
        assert_eq!(t.binds, [0]);
        let text = r#"SELECT "PERSON_ID", CAST("YEAR_OF_BIRTH" AS NVARCHAR(5000)) AS "Y" FROM "CDM"."PERSON""#;
        let t = walked(text, ParamStyle::Question).unwrap_or_else(|e| panic!("{text}: {e:?}"));
        assert!(
            !t.statements[0].to_ascii_uppercase().contains("NVARCHAR"),
            "{:?}",
            t.statements
        );
        for sql in [
            // HANA's TINYINT is unsigned: no conversion to it is verified.
            r#"SELECT "PERSON_ID", CAST("YEAR_OF_BIRTH" AS TINYINT) AS "T" FROM "CDM"."PERSON""#,
            // Without a size, or too short for the text: may cut it on HANA.
            r#"SELECT "PERSON_ID", CAST("YEAR_OF_BIRTH" AS NVARCHAR) AS "Y" FROM "CDM"."PERSON""#,
            r#"SELECT "PERSON_ID", CAST("YEAR_OF_BIRTH" AS NVARCHAR(4)) AS "Y" FROM "CDM"."PERSON""#,
        ] {
            match walked(sql, ParamStyle::Question) {
                Err(TranslateError::Unsupported { construct, .. }) => {
                    assert!(construct.starts_with("HANA CAST of"), "{sql}: {construct}")
                }
                other => panic!("{sql}: {other:?}"),
            }
        }
    }

    /// HANA's reader gives `COALESCE`, `YEAR`, `MONTH` and `DAYOFMONTH` as plain functions
    /// where DuckDB's gives typed nodes (`coalesce`, `year`, …): found by HANA's names for
    /// them, they translate as DuckDB's do (`coalesce`, `year`). A function the walker has no
    /// mapping for still declines (`LENGTH`).
    #[cfg(feature = "engine-hana")]
    #[test]
    fn gap_function_shapes() {
        let sql = r#"SELECT "ID", COALESCE("S", 'x') AS "C", YEAR("D") AS "Y", MONTH("D") AS "M", DAYOFMONTH("D") AS "DD" FROM "CDM"."EVENTS""#;
        walked(sql, ParamStyle::Question).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        let length = r#"SELECT "ID", LENGTH("S") AS "L" FROM "CDM"."EVENTS""#;
        match walked(length, ParamStyle::Question) {
            Err(TranslateError::Unsupported { construct, .. }) => {
                assert!(construct.contains("function LENGTH"), "{construct}")
            }
            other => panic!("{length}: {other:?}"),
        }
    }

    /// `UPPER(s)` compared with upper-case ASCII constants (`upper-in`, `upper-literal`)
    /// translates as DuckDB's `upper` does to HANA, by the pair's own case-mapping override;
    /// `UPPER` as a value and `LOWER` decline with HANA's message.
    #[cfg(feature = "engine-hana")]
    #[test]
    fn gap_case_mapping_overrides() {
        let sql =
            r#"SELECT "ID" FROM "CDM"."EVENTS" WHERE UPPER("S") IN ('A', 'B') OR UPPER("S") = 'C'"#;
        walked(sql, ParamStyle::Question).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        for sql in [
            r#"SELECT "ID", UPPER("S") AS "U" FROM "CDM"."EVENTS""#,
            r#"SELECT "ID" FROM "CDM"."EVENTS" WHERE LOWER("S") = 'a'"#,
        ] {
            match walked(sql, ParamStyle::Question) {
                Err(TranslateError::Unsupported { construct, .. }) => assert!(
                    construct.starts_with("HANA upper or lower other than"),
                    "{sql}: {construct}"
                ),
                other => panic!("{sql}: {other:?}"),
            }
        }
    }

    /// HANA's reader gives `s LIKE_REGEXPR pattern [FLAG 'i']` (`regexp-literal-i`,
    /// `regexp-not`) as a predicate node, not as a call of HANA's name for the match: read as
    /// that call, it translates as DuckDB's `regexp_matches` does to HANA; a pattern outside
    /// the portable subset still declines (`regexp-dot`).
    #[cfg(feature = "engine-hana")]
    #[test]
    fn gap_regex_predicate() {
        for sql in [
            r#"SELECT "ID" FROM "CDM"."EVENTS" WHERE "S" LIKE_REGEXPR 'diab' FLAG 'i'"#,
            r#"SELECT "ID" FROM "CDM"."EVENTS" WHERE NOT "S" LIKE_REGEXPR '^a'"#,
            r#"SELECT "ID" FROM "CDM"."EVENTS" WHERE "S" NOT LIKE_REGEXPR '^a'"#,
        ] {
            let t = walked(sql, ParamStyle::Question).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
            assert!(
                t.statements[0]
                    .to_ascii_lowercase()
                    .contains("regexp_matches("),
                "{:?}",
                t.statements
            );
        }
        let dot = r#"SELECT "ID" FROM "CDM"."EVENTS" WHERE "S" LIKE_REGEXPR 'a.b'"#;
        match walked(dot, ParamStyle::Question) {
            Err(TranslateError::Unsupported { construct, .. }) => {
                assert!(construct.contains("portable subset"), "{construct}")
            }
            other => panic!("{dot}: {other:?}"),
        }
    }

    /// HANA's `LIKE_REGEXPR` takes no flag or `FLAG 'i'` only: HANA has no `'c'` (DuckDB's
    /// `regexp_matches` option, which writes no flag), so a predicate with `FLAG 'c'` (or any
    /// other flag) declines, where it was read as DuckDB's call and its flag dropped.
    #[cfg(feature = "engine-hana")]
    #[test]
    fn gap_hana_regex_flags() {
        for sql in [
            r#"SELECT "ID" FROM "CDM"."EVENTS" WHERE "S" LIKE_REGEXPR 'diab' FLAG 'c'"#,
            r#"SELECT "ID" FROM "CDM"."EVENTS" WHERE "S" NOT LIKE_REGEXPR 'diab' FLAG 'c'"#,
            r#"SELECT "ID" FROM "CDM"."EVENTS" WHERE NOT "S" LIKE_REGEXPR 'diab' FLAG 'm'"#,
        ] {
            match walked(sql, ParamStyle::Question) {
                Err(TranslateError::Unsupported { construct, .. }) => assert!(
                    construct.contains("LIKE_REGEXPR FLAG other than 'i'"),
                    "{sql}: {construct}"
                ),
                other => panic!("{sql}: {other:?}"),
            }
        }
    }

    /// DuckDB computes `+`, `-`, `*` and unary `-` of a `UTINYINT` in 8 bits and fails past
    /// them (`tinyint-negate`, `tinyint-subtract`, `tinyint-add-columns`, `tinyint-multiply`),
    /// where HANA returns a value: a target error is not an equal result, so the pair declines
    /// (as duckdb>hana does on HANA's `TINYINT`). Compared or returned, it still translates.
    #[cfg(feature = "engine-hana")]
    #[test]
    fn gap_narrow_arith_on_target() {
        for sql in [
            r#"SELECT -"TI" FROM "CDM"."SMALL""#,
            r#"SELECT "TI" - 1 FROM "CDM"."SMALL""#,
            r#"SELECT "TI" + "TI" FROM "CDM"."SMALL""#,
            r#"SELECT "TI" * 2 FROM "CDM"."SMALL""#,
        ] {
            match walked(sql, ParamStyle::Question) {
                Err(TranslateError::Unsupported { construct, .. }) => assert_eq!(
                    construct,
                    "HANA arithmetic on an integer DuckDB computes in 8 bits (it fails past them)",
                    "{sql}"
                ),
                other => panic!("{sql}: {other:?}"),
            }
        }
        let plain = r#"SELECT "TI" FROM "CDM"."SMALL" WHERE "TI" > 1"#;
        walked(plain, ParamStyle::Question).unwrap_or_else(|e| panic!("{plain}: {e:?}"));
    }

    /// A catalog that finds names exactly as given (a target whose tables were created both
    /// with and without quotes): schemas `schemas`, each with the tables `tables`, of one
    /// column `ID INTEGER`.
    #[cfg(feature = "engine-hana")]
    struct Cased {
        schemas: &'static [&'static str],
        tables: &'static [&'static str],
    }

    #[cfg(feature = "engine-hana")]
    impl Catalog for Cased {
        fn schema(&self, name: &str) -> Option<String> {
            self.schemas
                .iter()
                .find(|s| **s == name)
                .map(|s| s.to_string())
        }

        fn table(&self, schema: &str, name: &str) -> Option<Table> {
            let t = self.tables.iter().find(|t| **t == name)?;
            self.schemas.contains(&schema).then(|| Table {
                name: t.to_string(),
                columns: vec![Column {
                    name: "id".to_string(),
                    target_type: "INTEGER".to_string(),
                    source_type: None,
                }],
            })
        }
    }

    /// Exact `from` → `to` of `sql` over `catalog`, the default schema `cdm`.
    #[cfg(feature = "engine-hana")]
    fn over(
        from: Engine,
        to: Engine,
        catalog: &Cased,
        sql: &str,
    ) -> Result<crate::engine::Translated, TranslateError> {
        let opts = Options {
            mode: Mode::Exact,
            catalog: Some(catalog),
            names: NameScope {
                catalog_alias: None,
                default_schema: Some("cdm".to_string()),
            },
            param_style: ParamStyle::Question,
            ..Options::default()
        };
        super::super::translate(sql, &plan_of(from, to), &opts)
    }

    /// A schema or table name is found as the source reads it: HANA folds an unquoted name to
    /// upper case and reads a quoted one as written. Over a catalog that matches exactly,
    /// HANA's unquoted `CDM.PERSON` finds DuckDB's `cdm.person` (both created without quotes)
    /// and a quoted `"person"` finds `person`; a quoted `"Person"`, which DuckDB has only as
    /// `person`, and a name the catalog has in two cases decline. PostgreSQL folds to lower
    /// case: its `cdm.person` finds HANA's `CDM.PERSON`.
    #[cfg(feature = "engine-hana")]
    #[test]
    fn gap_catalog_name_folding() {
        let duckdb = Cased {
            schemas: &["cdm"],
            tables: &["person"],
        };
        for sql in [
            r#"SELECT COUNT(*) AS "N" FROM CDM.PERSON"#,
            r#"SELECT COUNT(*) AS "N" FROM cdm.person"#,
            r#"SELECT COUNT(*) AS "N" FROM CDM."person""#,
            r#"SELECT COUNT(*) AS "N" FROM "CDM"."PERSON""#,
        ] {
            let t = over(Engine::Hana, Engine::DuckDb, &duckdb, sql)
                .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
            assert!(
                t.statements[0].contains(r#""cdm"."person""#),
                "{sql}: {:?}",
                t.statements
            );
        }
        let two = Cased {
            schemas: &["cdm"],
            tables: &["person", "PERSON"],
        };
        for (catalog, sql, part) in [
            (
                &duckdb,
                r#"SELECT COUNT(*) AS "N" FROM CDM."Person""#,
                "HANA table name DuckDB has only in another case",
            ),
            (
                &duckdb,
                r#"SELECT COUNT(*) AS "N" FROM "Cdm".PERSON"#,
                "HANA schema name DuckDB has only in another case",
            ),
            (
                &two,
                r#"SELECT COUNT(*) AS "N" FROM CDM.PERSON"#,
                "HANA table name DuckDB has in more than one case",
            ),
        ] {
            match over(Engine::Hana, Engine::DuckDb, catalog, sql) {
                Err(TranslateError::Unsupported { construct, .. }) => {
                    assert_eq!(construct, part, "{sql}")
                }
                other => panic!("{sql}: {other:?}"),
            }
        }
        #[cfg(feature = "engine-postgresql")]
        {
            let hana = Cased {
                schemas: &["CDM"],
                tables: &["PERSON"],
            };
            let sql = "SELECT count(*) AS n FROM cdm.person";
            let t = over(Engine::PostgreSql, Engine::Hana, &hana, sql)
                .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
            assert!(
                t.statements[0].contains(r#""CDM"."PERSON""#),
                "{:?}",
                t.statements
            );
            let sql = r#"SELECT count(*) AS n FROM cdm."Person""#;
            match over(Engine::PostgreSql, Engine::Hana, &hana, sql) {
                Err(TranslateError::Unsupported { construct, .. }) => assert_eq!(
                    construct,
                    "PostgreSQL table name HANA has only in another case"
                ),
                other => panic!("{sql}: {other:?}"),
            }
        }
    }

    /// HANA's integer overflow is unverified ("may widen"), DuckDB's an error: an integer `+`,
    /// `-`, `*`, unary `-` (but of a literal) or narrowing `CAST` that HANA computes past its
    /// type may return a value where DuckDB fails (`Numeric::overflow`, read through
    /// `Pair::overflows_alike`), so HANA → DuckDB declines it; a widening `CAST`, a negated
    /// literal and DuckDB → DuckDB (an error on the source either way) still translate.
    #[cfg(feature = "engine-hana")]
    #[test]
    fn gap_integer_overflow() {
        let message = "HANA integer arithmetic or narrowing CAST (an integer past its type is \
                       unverified on HANA, an error on DuckDB)";
        for sql in [
            r#"SELECT "PERSON_ID" + 1 AS "P" FROM "CDM"."PERSON""#,
            r#"SELECT "YEAR_OF_BIRTH" - "YEAR_OF_BIRTH" AS "P" FROM "CDM"."PERSON""#,
            r#"SELECT "PERSON_ID" * 2 AS "P" FROM "CDM"."PERSON""#,
            r#"SELECT -"YEAR_OF_BIRTH" AS "P" FROM "CDM"."PERSON""#,
            r#"SELECT CAST("PERSON_ID" AS INTEGER) AS "P" FROM "CDM"."PERSON""#,
            r#"SELECT CAST("YEAR_OF_BIRTH" AS SMALLINT) AS "P" FROM "CDM"."PERSON""#,
            r#"SELECT "PERSON_ID" FROM "CDM"."PERSON" WHERE "YEAR_OF_BIRTH" + 1 > 2000"#,
        ] {
            match walked(sql, ParamStyle::Question) {
                Err(TranslateError::Unsupported { construct, .. }) => {
                    assert_eq!(construct, message, "{sql}")
                }
                other => panic!("{sql}: {other:?}"),
            }
        }
        for sql in [
            r#"SELECT CAST("YEAR_OF_BIRTH" AS BIGINT) AS "W" FROM "CDM"."PERSON""#,
            r#"SELECT "PERSON_ID" FROM "CDM"."PERSON" WHERE "YEAR_OF_BIRTH" > -1"#,
        ] {
            walked(sql, ParamStyle::Question).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        }
        let same = plan_of(Engine::DuckDb, Engine::DuckDb);
        let sql =
            "SELECT person_id + 1 AS p, -year_of_birth AS y, CAST(person_id AS INTEGER) AS i \
                   FROM cdm.person";
        super::super::translate(sql, &same, &options(ParamStyle::Dollar))
            .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    }

    /// The source's `NULL` order is written where the target would sort them otherwise: between
    /// engines that sort `NULL`s alike by default (DuckDB → DuckDB) an order item says nothing
    /// unless the source did; where the defaults differ (HANA → DuckDB) every item says it
    /// (`Pair::nulls`).
    #[cfg(feature = "engine-hana")]
    #[test]
    fn gap_nulls_clause() {
        use crate::engine::rules::pair;
        use crate::engine::types::views;
        let same = plan_of(Engine::DuckDb, Engine::DuckDb);
        let opts = options(ParamStyle::Dollar);
        let walk = |sql: &str| {
            super::super::translate(sql, &same, &opts)
                .unwrap_or_else(|e| panic!("{sql}: {e:?}"))
                .statements
                .remove(0)
        };
        let plain = walk("SELECT person_id FROM cdm.person ORDER BY person_id, year_of_birth DESC");
        assert!(!plain.contains("NULLS"), "{plain}");
        let written = walk("SELECT person_id FROM cdm.person ORDER BY person_id NULLS FIRST");
        assert!(written.contains("NULLS FIRST"), "{written}");
        let t = walked(BY_YEAR, ParamStyle::Dollar).unwrap_or_else(|e| panic!("{e:?}"));
        assert!(
            t.statements[0].contains("NULLS FIRST"),
            "{:?}",
            t.statements
        );

        let duckdb = pair(Engine::DuckDb, Engine::DuckDb, &views::NATIVE).expect("semantics");
        assert_eq!(duckdb.nulls(true, None), Ok(None));
        assert_eq!(duckdb.nulls(false, Some(true)), Ok(Some(true)));
        let hana = pair(Engine::Hana, Engine::DuckDb, &views::NATIVE).expect("semantics");
        assert_eq!(hana.nulls(false, None), Ok(Some(true)));
        assert_eq!(hana.nulls(true, None), Ok(Some(false)));
    }

    /// A text ordered by code point on the source is ordered in the target's collation that
    /// orders so (DuckDB → PostgreSQL: `COLLATE "C"`, `Rewrite::Collate`), in a query and in a
    /// window (`rank()`, which numbers ties alike: `row_number()` needs a total order); `min`
    /// and `max`, which take no collation, decline, as does an order the target has no
    /// collation for (PostgreSQL → DuckDB: its default collation).
    #[cfg(feature = "engine-postgresql")]
    #[test]
    fn gap_collate_order() {
        let opts = options(ParamStyle::Dollar);
        let walk = |plan: &Plan, sql: &str| super::super::translate(sql, plan, &opts);
        let to_postgresql = plan_of(Engine::DuckDb, Engine::PostgreSql);
        for sql in [
            "SELECT s FROM cdm.events ORDER BY s",
            "SELECT id, rank() OVER (ORDER BY s) AS n FROM cdm.events",
        ] {
            let t = walk(&to_postgresql, sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
            assert!(
                t.statements[0].contains(r#"COLLATE "C""#),
                "{:?}",
                t.statements
            );
        }
        for (plan, sql) in [
            (&to_postgresql, "SELECT min(s) AS m FROM cdm.events"),
            (
                &plan_of(Engine::PostgreSql, Engine::DuckDb),
                "SELECT s FROM cdm.events ORDER BY s",
            ),
        ] {
            match walk(plan, sql) {
                Err(TranslateError::Unsupported { .. }) => {}
                other => panic!("{sql}: {other:?}"),
            }
        }
    }

    /// Integers the source divides as `DOUBLE`s and the target truncates (DuckDB →
    /// PostgreSQL, `Rewrite::CastDst`) are divided as `DOUBLE`s on the target: the walker casts
    /// both operands (DuckDB → HANA had them cast by the pair's spelling). Between engines that
    /// divide alike (DuckDB → DuckDB) nothing is cast. PostgreSQL's spelling of the type
    /// (`DOUBLE PRECISION`) is its polyglot dialect's, built with the `engine-postgresql` feature
    /// (without it there is no PostgreSQL pair: `exact_to`).
    #[test]
    fn gap_division_casts() {
        let opts = options(ParamStyle::Dollar);
        let sql = "SELECT id / 2 AS q FROM cdm.events";
        let walk = |from, to| {
            super::super::translate(sql, &plan_of(from, to), &opts)
                .unwrap_or_else(|e| panic!("{sql}: {e:?}"))
                .statements
                .remove(0)
        };
        #[cfg(feature = "engine-postgresql")]
        {
            let cast = walk(Engine::DuckDb, Engine::PostgreSql);
            assert!(
                cast.contains("CAST(")
                    && cast.contains("AS DOUBLE PRECISION) / CAST(2 AS DOUBLE PRECISION)"),
                "{cast}"
            );
        }
        let plain = walk(Engine::DuckDb, Engine::DuckDb);
        assert!(!plain.contains("CAST("), "{plain}");
    }

    /// `year`, `month` and `day` follow both engines' facts (`Pair::function`): PostgreSQL has
    /// none of them and gives `EXTRACT` a `NUMERIC`, so DuckDB → PostgreSQL writes
    /// `CAST(EXTRACT(YEAR FROM d) AS BIGINT)` (`Rewrite::CastResult`, DuckDB's `BIGINT`); a
    /// source's `EXTRACT` is read as the part, and PostgreSQL → DuckDB, whose results differ
    /// in type the other way, declines. HANA → DuckDB, integers on both, is as before.
    #[cfg(all(feature = "engine-postgresql", feature = "engine-hana"))]
    #[test]
    fn gap_date_parts() {
        let opts = options(ParamStyle::Dollar);
        let walk = |from, to, sql: &str| super::super::translate(sql, &plan_of(from, to), &opts);
        let sql = "SELECT year(d) AS y, month(d) AS m, day(d) AS dd FROM cdm.events";
        let t = walk(Engine::DuckDb, Engine::PostgreSql, sql)
            .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        let out = &t.statements[0];
        for part in ["YEAR", "MONTH", "DAY"] {
            assert!(out.contains(&format!("CAST(EXTRACT({part} FROM ")), "{out}");
        }
        assert!(out.contains("AS BIGINT)"), "{out}");
        let extract = "SELECT EXTRACT(YEAR FROM d) AS y FROM cdm.events";
        match walk(Engine::PostgreSql, Engine::DuckDb, extract) {
            Err(TranslateError::Unsupported { construct, .. }) => {
                assert!(construct.contains("Year"), "{construct}")
            }
            other => panic!("{extract}: {other:?}"),
        }
        let hana = r#"SELECT "ID", YEAR("D") AS "Y" FROM "CDM"."EVENTS""#;
        walked(hana, ParamStyle::Question).unwrap_or_else(|e| panic!("{hana}: {e:?}"));
    }

    /// PostgreSQL runs a `FULL JOIN` only on a merge- or hash-joinable condition
    /// (`QueryRules::full_join_any_condition`): with it on either side, a `FULL JOIN` without
    /// an `=` of the joined table and the tables to its left declines (PostgreSQL → DuckDB
    /// would return rows where the source fails, DuckDB → PostgreSQL fail on the target); one
    /// with such an `=` among its `AND` terms, or a constant condition, translates. Between
    /// engines that run any condition (DuckDB → DuckDB) nothing changes.
    #[cfg(feature = "engine-postgresql")]
    #[test]
    fn gap_full_join_conditions() {
        let opts = options(ParamStyle::Dollar);
        let walk = |from, to, sql: &str| super::super::translate(sql, &plan_of(from, to), &opts);
        let non_equi = "SELECT e.id, p.person_id FROM cdm.events AS e FULL JOIN cdm.person AS p \
                        ON e.id < p.person_id";
        let joinable = [
            "SELECT e.id, p.person_id FROM cdm.events AS e FULL JOIN cdm.person AS p \
             ON e.id = p.person_id AND p.year_of_birth > 1",
            "SELECT e.id, p.person_id FROM cdm.events AS e FULL JOIN cdm.person AS p ON 1 = 1",
        ];
        for (from, to) in [
            (Engine::PostgreSql, Engine::DuckDb),
            (Engine::DuckDb, Engine::PostgreSql),
        ] {
            match walk(from, to, non_equi) {
                Err(TranslateError::Unsupported { construct, .. }) => {
                    assert!(construct.contains("FULL JOIN without an ="), "{construct}")
                }
                other => panic!("{non_equi}: {other:?}"),
            }
            for sql in joinable {
                walk(from, to, sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
            }
        }
        walk(Engine::DuckDb, Engine::DuckDb, non_equi)
            .unwrap_or_else(|e| panic!("{non_equi}: {e:?}"));
    }

    /// HANA's writer takes a `CAST` to an integer type only in HANA's own spelling, and writes
    /// unbounded text as `TEXT` (a large object): from a source other than DuckDB (PostgreSQL
    /// → HANA) the pair's spelling writes HANA's `INTEGER` (a typed parameter's too) and
    /// `NVARCHAR(5000)`, as DuckDB → HANA does.
    #[cfg(all(feature = "engine-postgresql", feature = "engine-hana"))]
    #[test]
    fn gap_hana_casts() {
        let opts = options(ParamStyle::Question);
        let sql = "SELECT id, CAST(id AS VARCHAR) AS v FROM cdm.events WHERE id = $1";
        let t = super::super::translate(sql, &plan_of(Engine::PostgreSql, Engine::Hana), &opts)
            .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        assert_eq!(t.binds, [0]);
        let out = &t.statements[0];
        assert!(out.contains("AS NVARCHAR(5000))"), "{out}");
        assert!(out.contains("CAST(? AS INTEGER)"), "{out}");
        assert!(!out.contains("TEXT"), "{out}");
    }

    /// The unsupported construct `from` → `to` gives `sql`, which must contain `part`.
    fn declined(from: Engine, to: Engine, sql: &str, part: &str) {
        let opts = options(ParamStyle::Dollar);
        match super::super::translate(sql, &plan_of(from, to), &opts) {
            Err(TranslateError::Unsupported { construct, .. }) => {
                assert!(construct.contains(part), "{sql}: {construct}")
            }
            other => panic!("{sql}: {other:?}"),
        }
    }

    /// A checked construct (non-ASCII text order, `lower`, `/` by a column, text to integer,
    /// `concat`) fails on the target where its check does not hold, so that the caller runs the
    /// statement on the source: trex does (its scan falls back to DuckDB); a caller reading
    /// natively does not, so DuckDB → HANA over the native view declines each, as over trex's
    /// view it checks it.
    #[cfg(feature = "engine-hana")]
    #[test]
    fn gap_checked_constructs_need_fallback() {
        let sqls = [
            "SELECT id FROM cdm.events ORDER BY s, id",
            "SELECT lower(s) AS l FROM cdm.events",
            "SELECT id / id AS q FROM cdm.events",
            "SELECT CAST(s AS INTEGER) AS i FROM cdm.events",
            "SELECT concat(s, 'a') AS c FROM cdm.events",
        ];
        for sql in sqls {
            declined(Engine::DuckDb, Engine::Hana, sql, "DuckDB ");
        }
        let trex = Options {
            view: &crate::engine::views::TREX_HANA_SCAN,
            output: crate::engine::OutputNames::Positional,
            ..options(ParamStyle::Question)
        };
        for sql in sqls {
            let t = super::super::translate(sql, &plan_of(Engine::DuckDb, Engine::Hana), &trex)
                .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
            assert!(
                t.statements[0].contains("CASE WHEN"),
                "{sql}: {:?}",
                t.statements
            );
        }
    }

    /// PostgreSQL sums a `BIGINT` into a `NUMERIC` (`Numeric::sum_bigint`) and narrower
    /// integers into a `BIGINT`: against DuckDB's `HUGEINT`, `sum` of a `BIGINT` declines both
    /// ways and `sum` of an `INTEGER` translates (cast to `BIGINT`); DuckDB → DuckDB sums a
    /// `BIGINT` as written.
    #[cfg(feature = "engine-postgresql")]
    #[test]
    fn gap_sum_bigint() {
        let opts = options(ParamStyle::Dollar);
        let wide = "SELECT sum(person_id) AS s FROM cdm.person";
        let narrow = "SELECT sum(year_of_birth) AS s FROM cdm.person";
        for (from, to) in [
            (Engine::DuckDb, Engine::PostgreSql),
            (Engine::PostgreSql, Engine::DuckDb),
        ] {
            declined(from, to, wide, "sum of Int(Wide)");
            super::super::translate(narrow, &plan_of(from, to), &opts)
                .unwrap_or_else(|e| panic!("{narrow}: {e:?}"));
        }
        super::super::translate(wide, &plan_of(Engine::DuckDb, Engine::DuckDb), &opts)
            .unwrap_or_else(|e| panic!("{wide}: {e:?}"));
    }

    /// `date_trunc` and `date_diff` follow both engines' function facts (`Pair::function`):
    /// PostgreSQL has no `date_diff` fact (no such function), so DuckDB → PostgreSQL declines
    /// it; a unit no fact gives a meaning (`'hour'`) declines between DuckDB and DuckDB too; a
    /// verified unit translates.
    #[cfg(feature = "engine-postgresql")]
    #[test]
    fn gap_date_function_facts() {
        let opts = options(ParamStyle::Dollar);
        let diff = "SELECT date_diff('day', d, d) AS n FROM cdm.events";
        declined(Engine::DuckDb, Engine::PostgreSql, diff, "DateDiff");
        for sql in [
            "SELECT date_diff('hour', d, d) AS n FROM cdm.events",
            "SELECT date_trunc('hour', d) AS t FROM cdm.events",
        ] {
            declined(
                Engine::DuckDb,
                Engine::DuckDb,
                sql,
                "unit without a verified meaning",
            );
        }
        super::super::translate(diff, &plan_of(Engine::DuckDb, Engine::DuckDb), &opts)
            .unwrap_or_else(|e| panic!("{diff}: {e:?}"));
    }

    /// A call the walker keeps (`date_trunc`, `date_diff`, `regexp_matches`) is written with the
    /// arguments it walked and nothing else of the source's node: a comment after it does not
    /// reach the output, as when the walker built the call anew.
    #[test]
    fn a_comment_after_a_kept_call_is_dropped() {
        let opts = options(ParamStyle::Dollar);
        let plan = plan_of(Engine::DuckDb, Engine::DuckDb);
        for sql in [
            "SELECT date_trunc('day', d) /* note */ AS t FROM cdm.events",
            "SELECT date_diff('day', d, d) /* note */ AS n FROM cdm.events",
            "SELECT id FROM cdm.events WHERE regexp_matches(s, 'diab') /* note */",
        ] {
            let t = super::super::translate(sql, &plan, &opts)
                .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
            assert!(!t.statements[0].contains("note"), "{:?}", t.statements);
        }
    }

    /// `/` by zero is `NULL` on DuckDB and an error on PostgreSQL (`Numeric::div_by_zero`):
    /// DuckDB → PostgreSQL declines `/` by other than a positive integer literal (the target
    /// would fail where the source returns a value); DuckDB → DuckDB translates it.
    #[cfg(feature = "engine-postgresql")]
    #[test]
    fn gap_division_by_zero() {
        let opts = options(ParamStyle::Dollar);
        let sql = "SELECT year_of_birth / year_of_birth AS q FROM cdm.person";
        declined(Engine::DuckDb, Engine::PostgreSql, sql, "zero divisor");
        declined(
            Engine::DuckDb,
            Engine::PostgreSql,
            "SELECT year_of_birth / 0 AS q FROM cdm.person",
            "zero divisor",
        );
        super::super::translate(sql, &plan_of(Engine::DuckDb, Engine::DuckDb), &opts)
            .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    }

    /// SQL Server sorts `NULL`s first ascending and last descending and reads no `NULLS FIRST`
    /// or `NULLS LAST` (`NullOrder::nulls_clause`): from DuckDB, which sorts them last both
    /// ways, an ascending item declines, naming the `NULL` order, and a descending one, sorted
    /// alike, translates as written; `min`, which no `NULL` order changes, translates.
    #[cfg(feature = "engine-tsql")]
    #[test]
    fn gap_nulls_per_direction() {
        let opts = options(ParamStyle::Question);
        let plan = plan_of(Engine::DuckDb, Engine::SqlServer);
        let walk = |sql: &str| super::super::translate(sql, &plan, &opts);
        match walk("SELECT year_of_birth FROM cdm.person ORDER BY year_of_birth") {
            Err(TranslateError::Unsupported { construct, .. }) => assert!(
                construct.contains("NULLs last") && construct.contains("NULLS FIRST or NULLS LAST"),
                "{construct}"
            ),
            other => panic!("{other:?}"),
        }
        for sql in [
            "SELECT year_of_birth FROM cdm.person ORDER BY year_of_birth DESC",
            "SELECT min(year_of_birth) AS m FROM cdm.person",
        ] {
            let t = walk(sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
            assert!(!t.statements[0].contains("NULLS"), "{:?}", t.statements);
        }
    }

    /// `LIKE` compares text as `=` does: SQL Server's ignores case (its `TextEquality`;
    /// `LIKE 'a%'` also matches `'Apple'`), so DuckDB → SQL Server declines a `LIKE`, naming
    /// why, and SQL Server → DuckDB too; between engines that compare text by its bytes (DuckDB
    /// → DuckDB, DuckDB → PostgreSQL) it translates as before.
    #[cfg(all(feature = "engine-tsql", feature = "engine-postgresql"))]
    #[test]
    fn gap_like_equality() {
        let sql = "SELECT id FROM cdm.events WHERE s LIKE 'a%'";
        for (from, to) in [
            (Engine::DuckDb, Engine::SqlServer),
            (Engine::SqlServer, Engine::DuckDb),
        ] {
            declined(from, to, sql, "compare text differently");
        }
        let opts = options(ParamStyle::Dollar);
        for to in [Engine::DuckDb, Engine::PostgreSql] {
            super::super::translate(sql, &plan_of(Engine::DuckDb, to), &opts)
                .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        }
    }

    /// T-SQL's `VARCHAR` without a length is `VARCHAR(30)` in a `CAST`, in the code page: to SQL
    /// Server the pair's spelling writes unbounded text, a text parameter's and an integer's
    /// cast to text, as `NVARCHAR(MAX)`.
    #[cfg(feature = "engine-tsql")]
    #[test]
    fn gap_sqlserver_text_casts() {
        let mut opts = options(ParamStyle::Question);
        opts.params = vec![NType::Text {
            max_units: None,
            fixed: false,
        }];
        let sql = "SELECT id, CAST(id AS VARCHAR) AS v FROM cdm.events WHERE $1 IS NOT NULL";
        let t = super::super::translate(sql, &plan_of(Engine::DuckDb, Engine::SqlServer), &opts)
            .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        assert_eq!(t.binds, [0]);
        let out = &t.statements[0];
        assert!(out.contains("CAST(? AS NVARCHAR(MAX))"), "{out}");
        assert!(out.contains("AS NVARCHAR(MAX)) AS"), "{out}");
        assert!(!out.contains("AS VARCHAR)"), "{out}");
    }

    /// A source's `CAST` to a common text type is read as the whole text only where the source
    /// keeps it (`TextSemantics::cast`): SQL Server's `VARCHAR` is `VARCHAR(30)` in its code
    /// page, so SQL Server → DuckDB declines it, of text or of an integer (the translation would
    /// drop the cut, or write unbounded text); PostgreSQL's `VARCHAR(n)` cuts to `n`, its
    /// `VARCHAR` does not; DuckDB ignores a length.
    #[cfg(all(feature = "engine-tsql", feature = "engine-postgresql"))]
    #[test]
    fn gap_source_text_casts() {
        let opts = options(ParamStyle::Dollar);
        for sql in [
            "SELECT id, CAST(s AS VARCHAR) AS v FROM cdm.events",
            "SELECT id, CAST(id AS VARCHAR) AS v FROM cdm.events",
        ] {
            declined(
                Engine::SqlServer,
                Engine::DuckDb,
                sql,
                "SQL Server CAST to text without a length",
            );
        }
        declined(
            Engine::PostgreSql,
            Engine::DuckDb,
            "SELECT id, CAST(s AS VARCHAR(3)) AS v FROM cdm.events",
            "PostgreSQL CAST to VARCHAR(3)",
        );
        for (from, sql) in [
            (
                Engine::PostgreSql,
                "SELECT id, CAST(id AS VARCHAR) AS v FROM cdm.events",
            ),
            (
                Engine::DuckDb,
                "SELECT id, CAST(s AS VARCHAR(3)) AS v FROM cdm.events",
            ),
        ] {
            super::super::translate(sql, &plan_of(from, Engine::DuckDb), &opts)
                .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        }
    }

    /// Oracle reads the empty text `''` as `NULL` (`TextSemantics::empty_is_null`): a text that
    /// is `''` on DuckDB is `NULL` there, so Oracle → DuckDB declines a text column, and DuckDB
    /// → Oracle a text parameter and the literal `''`, naming why; DuckDB → PostgreSQL, whose
    /// engines both keep `''`, translates them as before.
    #[cfg(all(feature = "engine-oracle", feature = "engine-postgresql"))]
    #[test]
    fn gap_empty_is_null() {
        declined(
            Engine::Oracle,
            Engine::DuckDb,
            "SELECT s FROM cdm.events",
            "Oracle reads '' as NULL, DuckDB keeps it",
        );
        let text = |style| {
            let mut opts = options(style);
            opts.params = vec![NType::Text {
                max_units: None,
                fixed: false,
            }];
            opts
        };
        for sql in [
            "SELECT count(*) AS n FROM cdm.events WHERE $1 IS NOT NULL",
            "SELECT count(*) AS n FROM cdm.events WHERE '' IS NULL",
        ] {
            let plan = plan_of(Engine::DuckDb, Engine::Oracle);
            match super::super::translate(sql, &plan, &text(ParamStyle::Question)) {
                Err(TranslateError::Unsupported { construct, .. }) => assert!(
                    construct.contains("Oracle reads '' as NULL, DuckDB keeps it"),
                    "{sql}: {construct}"
                ),
                other => panic!("{sql}: {other:?}"),
            }
            let plan = plan_of(Engine::DuckDb, Engine::PostgreSql);
            super::super::translate(sql, &plan, &text(ParamStyle::Dollar))
                .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        }
    }

    /// Oracle's `DATE` holds a time of day (`column_type("DATE")` is a timestamp), and reads
    /// `CAST('2020-01-15' AS DATE)` by the session's date format: DuckDB → Oracle declines the
    /// literal's cast, naming why; DuckDB → DuckDB and DuckDB → PostgreSQL read it as before.
    #[cfg(all(feature = "engine-oracle", feature = "engine-postgresql"))]
    #[test]
    fn gap_date_cast() {
        let sql =
            "SELECT count(*) AS n FROM cdm.events WHERE CAST('2020-01-15' AS DATE) IS NOT NULL";
        declined(
            Engine::DuckDb,
            Engine::Oracle,
            sql,
            "DuckDB CAST to DATE (Oracle's DATE holds a time of day)",
        );
        let opts = options(ParamStyle::Dollar);
        for to in [Engine::DuckDb, Engine::PostgreSql] {
            super::super::translate(sql, &plan_of(Engine::DuckDb, to), &opts)
                .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        }
    }

    /// DuckDB divides integers as `DOUBLE`s, cast so on a target that divides them otherwise
    /// (`Rewrite::CastDst`); Oracle's `CAST(… AS DOUBLE)` is a `DOUBLE PRECISION`, a decimal, and
    /// no type of Oracle's that a `CAST` writes is a `DOUBLE` (`EngineSemantics::types`): DuckDB
    /// → Oracle declines `count(*) / 2`, naming why; DuckDB → SQL Server still casts to `FLOAT`.
    #[cfg(all(feature = "engine-oracle", feature = "engine-tsql"))]
    #[test]
    fn gap_double_division() {
        let sql = "SELECT count(*) / 2 AS h FROM cdm.events";
        declined(
            Engine::DuckDb,
            Engine::Oracle,
            sql,
            "DuckDB / of integers (it divides them as DOUBLEs; Oracle has no such type",
        );
        let t = super::super::translate(
            sql,
            &plan_of(Engine::DuckDb, Engine::SqlServer),
            &options(ParamStyle::Question),
        )
        .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        assert!(t.statements[0].contains("AS FLOAT)"), "{:?}", t.statements);
    }

    /// A `*` column is returned as a named one is (`Pair::outputs`): `cdm.codes.code` is a text
    /// on the source and an `INTEGER` on the target, `cdm.dated.d` a `DATE` on the source and a
    /// `TIMESTAMP` on the target, so `SELECT *` declines as `SELECT code` and `SELECT d` do,
    /// naming why; `SELECT *` of `cdm.person` translates as before.
    #[cfg(feature = "engine-postgresql")]
    #[test]
    fn gap_star_type_family() {
        // As a named item is (`Pair::outputs`): a text that is an integer, a date that is a
        // timestamp (one kind of type, so a check of the kind alone admitted it).
        for (sql, part) in [
            (
                "SELECT * FROM cdm.codes",
                "DuckDB select-list item of Unknown",
            ),
            ("SELECT code FROM cdm.codes", "DuckDB"),
            (
                "SELECT * FROM cdm.dated",
                "DuckDB select-list item of Unknown",
            ),
            (
                "SELECT t.* FROM cdm.dated AS t",
                "DuckDB select-list item of Unknown",
            ),
            ("SELECT d FROM cdm.dated", "DuckDB"),
        ] {
            declined(Engine::DuckDb, Engine::PostgreSql, sql, part);
        }
        let opts = options(ParamStyle::Dollar);
        let sql = "SELECT * FROM cdm.person";
        super::super::translate(sql, &plan_of(Engine::DuckDb, Engine::PostgreSql), &opts)
            .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    }

    /// Oracle's integers are `NUMBER`s (`Numeric::fixed_width_ints` false, `COUNT` a `NUMBER`),
    /// its `SMALLINT` and `INTEGER` are `NUMBER(38)` and its `DOUBLE PRECISION` a decimal float:
    /// Oracle → DuckDB declines a cast to those, a computation on `count`, and integer
    /// arithmetic on parameters, each of which DuckDB may fail or round where Oracle returns a
    /// value; a bare `count(*)` still translates, and DuckDB → PostgreSQL is unchanged.
    #[cfg(all(feature = "engine-oracle", feature = "engine-postgresql"))]
    #[test]
    fn gap_source_number_types() {
        let mut opts = options(ParamStyle::Dollar);
        let big = NType::Int {
            bits: 64,
            signed: true,
        };
        opts.params = vec![big.clone(), big];
        let plan = plan_of(Engine::Oracle, Engine::DuckDb);
        for (sql, part) in [
            (
                "SELECT CAST(count(*) AS SMALLINT) AS n FROM cdm.person",
                "Oracle CAST",
            ),
            (
                "SELECT CAST(count(*) AS DOUBLE PRECISION) + 1.5 AS v FROM cdm.person",
                "Oracle CAST",
            ),
            ("SELECT count(*) * 1000 AS n FROM cdm.person", "Oracle"),
            (
                "SELECT count(*) AS n FROM cdm.person WHERE $1 * $2 > 0",
                "Oracle arithmetic on Int",
            ),
        ] {
            match super::super::translate(sql, &plan, &opts) {
                Err(TranslateError::Unsupported { construct, .. }) => {
                    assert!(construct.contains(part), "{sql}: {construct}")
                }
                other => panic!("{sql}: {other:?}"),
            }
        }
        let sql = "SELECT count(*) AS n FROM cdm.person";
        super::super::translate(sql, &plan, &opts).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        let sql = "SELECT count(*) * 1000 AS n FROM cdm.person";
        let opts = options(ParamStyle::Dollar);
        super::super::translate(sql, &plan_of(Engine::DuckDb, Engine::PostgreSql), &opts)
            .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    }

    /// SQL Server's `COUNT` and `YEAR` are `INT`, DuckDB's `BIGINT`, and SQL Server computes an
    /// `INT` in its own type, failing past it: DuckDB → SQL Server declines a computation on
    /// either (`count(*) * 1000` fails there on 2,147,484 rows) and still translates them
    /// alone; DuckDB → PostgreSQL (`BIGINT` counts) is unchanged.
    #[cfg(all(feature = "engine-tsql", feature = "engine-postgresql"))]
    #[test]
    fn gap_function_result_types() {
        let to_sqlserver = |sql: &str| {
            super::super::translate(
                sql,
                &plan_of(Engine::DuckDb, Engine::SqlServer),
                &options(ParamStyle::Question),
            )
        };
        for sql in [
            "SELECT count(*) * 1000 AS m FROM cdm.person",
            "SELECT count(DISTINCT person_id) + 1 AS m FROM cdm.person",
            "SELECT year(d) * 1000 AS y FROM cdm.events",
        ] {
            match to_sqlserver(sql) {
                Err(TranslateError::Unsupported { construct, .. }) => {
                    assert!(
                        construct.contains("holds fewer values"),
                        "{sql}: {construct}"
                    )
                }
                other => panic!("{sql}: {other:?}"),
            }
        }
        for sql in [
            "SELECT count(*) AS n FROM cdm.person",
            "SELECT year(d) AS y FROM cdm.events",
            "SELECT year_of_birth, count(*) AS n FROM cdm.person GROUP BY year_of_birth \
             HAVING count(*) >= 1",
        ] {
            to_sqlserver(sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        }
        let sql = "SELECT count(*) * 1000 AS m FROM cdm.person";
        super::super::translate(
            sql,
            &plan_of(Engine::DuckDb, Engine::PostgreSql),
            &options(ParamStyle::Dollar),
        )
        .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    }

    /// A window aggregate is written without a frame clause, so it takes the target's default
    /// frame: SQL Server's is unverified (`QueryRules::default_frame`), so DuckDB → SQL Server
    /// and SQL Server → DuckDB decline it, with an `ORDER BY` or without; DuckDB → PostgreSQL
    /// (the same default) is unchanged.
    #[cfg(all(feature = "engine-tsql", feature = "engine-postgresql"))]
    #[test]
    fn gap_default_frame() {
        let sqlserver = |from, to, sql: &str| {
            super::super::translate(sql, &plan_of(from, to), &options(ParamStyle::Question))
        };
        for (from, to) in [
            (Engine::DuckDb, Engine::SqlServer),
            (Engine::SqlServer, Engine::DuckDb),
        ] {
            for sql in [
                "SELECT id, count(*) OVER (PARTITION BY d) AS n FROM cdm.events",
                "SELECT id, max(d) OVER (PARTITION BY id ORDER BY d DESC) AS m FROM cdm.events",
            ] {
                match sqlserver(from, to, sql) {
                    Err(TranslateError::Unsupported { construct, .. }) => assert!(
                        construct.contains("window aggregate with the default frame"),
                        "{sql}: {construct}"
                    ),
                    other => panic!("{sql}: {other:?}"),
                }
            }
        }
        let sql = "SELECT id, count(*) OVER (PARTITION BY d) AS n FROM cdm.events";
        super::super::translate(
            sql,
            &plan_of(Engine::DuckDb, Engine::PostgreSql),
            &options(ParamStyle::Dollar),
        )
        .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    }

    /// DuckDB ignores a `VARCHAR(n)` length in a `CAST` (its text is whole), where SQL Server
    /// and PostgreSQL cut to `n`: the target's own cast to text is written (the rule's
    /// `Rewrite::CastDst`), unbounded, as for `VARCHAR` without a length, not the length.
    #[cfg(all(feature = "engine-tsql", feature = "engine-postgresql"))]
    #[test]
    fn gap_target_text_cast_length() {
        let sized = "SELECT id, CAST(id AS VARCHAR(3)) AS v FROM cdm.events";
        let unbounded = "SELECT id, CAST(id AS VARCHAR) AS v FROM cdm.events";
        for (to, style) in [
            (Engine::SqlServer, ParamStyle::Question),
            (Engine::PostgreSql, ParamStyle::Dollar),
        ] {
            let out = |sql: &str| {
                super::super::translate(sql, &plan_of(Engine::DuckDb, to), &options(style))
                    .unwrap_or_else(|e| panic!("{sql}: {e:?}"))
                    .statements
            };
            let written = out(sized);
            assert!(!written[0].contains("(3)"), "{written:?}");
            assert_eq!(written, out(unbounded));
        }
    }

    /// `EXTRACT(YEAR FROM d)` is read as `year(d)` only from a source that writes the part so
    /// (its fact has no name); from DuckDB, which names it `year`, it stays an `EXTRACT`, which
    /// no fact verifies (to DuckDB as to HANA).
    #[cfg(feature = "engine-hana")]
    #[test]
    fn gap_extract_source() {
        let sql = "SELECT EXTRACT(YEAR FROM d) AS y FROM cdm.events";
        for to in [Engine::DuckDb, Engine::Hana] {
            declined(Engine::DuckDb, to, sql, "xtract");
        }
    }
}
