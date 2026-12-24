//! The engine table: one [`EngineProfile`] per engine.

#[cfg(feature = "sqlrender")]
use super::TargetSide;
use super::{EngineProfile, ExactTo, Protect, SourceSide, Split, Targets};
#[cfg(feature = "sqlrender")]
use crate::ast::profile as side;
use crate::engine::semantics;
use crate::engine::{views, Engine, Mode, OutputNames};
use crate::error::TranslateError;
use polyglot_sql::DialectType;

/// Every profile once: the 13 SqlRender target sides' engines, in the order their write
/// dialects are registered, then HANA. An engine's source side and semantics are built with its
/// feature (`engine-duckdb`, `engine-postgresql`, `engine-tsql`, `engine-oracle`,
/// `engine-hana`), and an `Exact` pair with both engines' features.
pub(crate) static ENGINES: [EngineProfile; 14] = [
    EngineProfile {
        engine: Engine::DuckDb,
        display: "DuckDB",
        base: DialectType::DuckDB,
        stand_in: false,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::DUCKDB),
        #[cfg(not(feature = "engine-duckdb"))]
        source: None,
        #[cfg(feature = "engine-duckdb")]
        source: Some(SourceSide {
            reader: "duckdb",
            compatible_reader: None,
            split: Split::Whole,
            protect: Protect::None,
            preserving_to: Targets::None,
            // trex reads HANA through its scan, and its result by position. PostgreSQL, SQL
            // Server and Oracle are proven by the probes of pairs duckdb>postgresql,
            // duckdb>sqlserver and duckdb>oracle (`fixtures/probes`): each engine reads its own
            // tables of the same names, the result named as written. Their writers are
            // polyglot's HANA, PostgreSQL, T-SQL and Oracle dialects, each built with its
            // engine's feature.
            exact_to: &[
                #[cfg(feature = "engine-hana")]
                ExactTo {
                    to: Engine::Hana,
                    view: views::TREX_HANA_SCAN.name,
                    output: OutputNames::Positional,
                    regex: true,
                },
                #[cfg(feature = "engine-postgresql")]
                ExactTo {
                    to: Engine::PostgreSql,
                    view: views::NATIVE.name,
                    output: OutputNames::AsWritten,
                    regex: false,
                },
                #[cfg(feature = "engine-tsql")]
                ExactTo {
                    to: Engine::SqlServer,
                    view: views::NATIVE.name,
                    output: OutputNames::AsWritten,
                    regex: false,
                },
                #[cfg(feature = "engine-oracle")]
                ExactTo {
                    to: Engine::Oracle,
                    view: views::NATIVE.name,
                    output: OutputNames::AsWritten,
                    regex: false,
                },
            ],
            no_route: Some("DuckDB input without a HANA catalog (see translate_duckdb_to_hana)"),
        }),
        #[cfg(feature = "engine-duckdb")]
        semantics: Some(&semantics::DUCKDB),
        #[cfg(not(feature = "engine-duckdb"))]
        semantics: None,
    },
    EngineProfile {
        engine: Engine::PostgreSql,
        display: "PostgreSQL",
        base: DialectType::PostgreSQL,
        stand_in: false,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::POSTGRESQL),
        #[cfg(not(feature = "engine-postgresql"))]
        source: None,
        // Exact only (`translate_from` declines it, naming the target), and polyglot's
        // Preserving route takes it as any other source.
        #[cfg(feature = "engine-postgresql")]
        source: Some(SourceSide {
            reader: "postgresql",
            compatible_reader: None,
            split: Split::Whole,
            protect: Protect::None,
            preserving_to: Targets::None,
            // Proven by the probes of pairs postgresql>duckdb and postgresql>hana
            // (`fixtures/probes`): each engine reads its own tables of the same names, the
            // result named as written. Its reader is polyglot's PostgreSQL dialect, built with
            // the `engine-postgresql` feature.
            exact_to: &[
                #[cfg(feature = "engine-duckdb")]
                ExactTo {
                    to: Engine::DuckDb,
                    view: views::NATIVE.name,
                    output: OutputNames::AsWritten,
                    regex: false,
                },
                #[cfg(feature = "engine-duckdb")]
                ExactTo {
                    to: Engine::TrexDb,
                    view: views::NATIVE.name,
                    output: OutputNames::AsWritten,
                    regex: false,
                },
                #[cfg(feature = "engine-hana")]
                ExactTo {
                    to: Engine::Hana,
                    view: views::NATIVE.name,
                    output: OutputNames::AsWritten,
                    regex: false,
                },
            ],
            no_route: None,
        }),
        #[cfg(feature = "engine-postgresql")]
        semantics: Some(&semantics::POSTGRESQL),
        #[cfg(not(feature = "engine-postgresql"))]
        semantics: None,
    },
    EngineProfile {
        engine: Engine::SqlServer,
        display: "SQL Server",
        base: DialectType::TSQL,
        stand_in: false,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::SQLSERVER),
        #[cfg(not(feature = "engine-tsql"))]
        source: None,
        // OHDSI SQL in Compatible mode (the default: the first route found); plain T-SQL in
        // the other modes.
        #[cfg(feature = "engine-tsql")]
        source: Some(SourceSide {
            reader: "tsql",
            compatible_reader: Some("ohdsi"),
            split: Split::SqlRender,
            protect: Protect::OhdsiText,
            preserving_to: Targets::None,
            // Proven by the probes of pair sqlserver>duckdb (`fixtures/probes`): each engine
            // reads its own tables of the same names, the result named as written. Its reader
            // is polyglot's T-SQL dialect, built with the `engine-tsql` feature.
            exact_to: &[
                #[cfg(feature = "engine-duckdb")]
                ExactTo {
                    to: Engine::DuckDb,
                    view: views::NATIVE.name,
                    output: OutputNames::AsWritten,
                    regex: false,
                },
            ],
            no_route: None,
        }),
        #[cfg(feature = "engine-tsql")]
        semantics: Some(&semantics::SQLSERVER),
        #[cfg(not(feature = "engine-tsql"))]
        semantics: None,
    },
    EngineProfile {
        engine: Engine::Sqlite,
        display: "SQLite",
        base: DialectType::SQLite,
        stand_in: false,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::SQLITE),
        source: None,
        semantics: None,
    },
    EngineProfile {
        engine: Engine::Redshift,
        display: "Redshift",
        base: DialectType::Redshift,
        stand_in: false,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::REDSHIFT),
        source: None,
        semantics: None,
    },
    EngineProfile {
        engine: Engine::Snowflake,
        display: "Snowflake",
        base: DialectType::Snowflake,
        stand_in: false,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::SNOWFLAKE),
        source: None,
        semantics: None,
    },
    EngineProfile {
        engine: Engine::Oracle,
        display: "Oracle",
        base: DialectType::Oracle,
        stand_in: false,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::ORACLE),
        #[cfg(not(feature = "engine-oracle"))]
        source: None,
        // Exact only (`translate_from` declines it, naming the target), and no OHDSI reader
        // reads it (OHDSI SQL is SQL Server's).
        #[cfg(feature = "engine-oracle")]
        source: Some(SourceSide {
            reader: "oracle",
            compatible_reader: None,
            split: Split::Whole,
            protect: Protect::None,
            preserving_to: Targets::None,
            // Proven by the probes of pair oracle>duckdb (`fixtures/probes`): each engine reads
            // its own tables of the same names, the result named as written. Its reader is
            // polyglot's Oracle dialect, built with the `engine-oracle` feature.
            exact_to: &[
                #[cfg(feature = "engine-duckdb")]
                ExactTo {
                    to: Engine::DuckDb,
                    view: views::NATIVE.name,
                    output: OutputNames::AsWritten,
                    regex: false,
                },
            ],
            no_route: None,
        }),
        #[cfg(feature = "engine-oracle")]
        semantics: Some(&semantics::ORACLE),
        #[cfg(not(feature = "engine-oracle"))]
        semantics: None,
    },
    EngineProfile {
        engine: Engine::Spark,
        display: "Spark",
        base: DialectType::Spark,
        stand_in: false,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::SPARK),
        source: None,
        semantics: None,
    },
    EngineProfile {
        engine: Engine::BigQuery,
        display: "BigQuery",
        base: DialectType::BigQuery,
        stand_in: false,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::BIGQUERY),
        source: None,
        semantics: None,
    },
    EngineProfile {
        engine: Engine::Hive,
        display: "Hive",
        base: DialectType::Hive,
        stand_in: false,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::HIVE),
        source: None,
        semantics: None,
    },
    // Written through polyglot's Hive, with the Impala writer's settings.
    EngineProfile {
        engine: Engine::Impala,
        display: "Impala",
        base: DialectType::Hive,
        stand_in: true,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::IMPALA),
        source: None,
        semantics: None,
    },
    // Written through polyglot's PostgreSQL, with the Netezza writer's settings.
    EngineProfile {
        engine: Engine::Netezza,
        display: "Netezza",
        base: DialectType::PostgreSQL,
        stand_in: true,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::NETEZZA),
        source: None,
        semantics: None,
    },
    // Written through polyglot's generic SQL, with the IRIS writer's settings.
    EngineProfile {
        engine: Engine::Iris,
        display: "IRIS",
        base: DialectType::Generic,
        stand_in: true,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::IRIS),
        source: None,
        semantics: None,
    },
    // Not a SqlRender dialect: no Compatible or Preserving writer.
    EngineProfile {
        engine: Engine::Hana,
        display: "HANA",
        base: DialectType::HANA,
        stand_in: false,
        #[cfg(feature = "sqlrender")]
        target: None,
        #[cfg(not(feature = "engine-hana"))]
        source: None,
        // Read by `hana_dialect`: its mappings are verified against HANA for these targets only.
        #[cfg(feature = "engine-hana")]
        source: Some(SourceSide {
            reader: "hana",
            compatible_reader: None,
            split: Split::SqlRender,
            protect: Protect::HanaTokens,
            preserving_to: Targets::Only(&[Engine::PostgreSql, Engine::DuckDb, Engine::TrexDb]),
            // Proven by the probes of pairs hana>duckdb and hana>postgresql
            // (`fixtures/probes`): each engine reads its own tables of the same names, the
            // result named as written. Each writer is built with its engine's feature.
            exact_to: &[
                #[cfg(feature = "engine-duckdb")]
                ExactTo {
                    to: Engine::DuckDb,
                    view: views::NATIVE.name,
                    output: OutputNames::AsWritten,
                    regex: true,
                },
                #[cfg(feature = "engine-duckdb")]
                ExactTo {
                    to: Engine::TrexDb,
                    view: views::NATIVE.name,
                    output: OutputNames::AsWritten,
                    regex: true,
                },
                #[cfg(feature = "engine-postgresql")]
                ExactTo {
                    to: Engine::PostgreSql,
                    view: views::NATIVE.name,
                    output: OutputNames::AsWritten,
                    regex: false,
                },
            ],
            no_route: Some("HANA input (no verified mappings for this target)"),
        }),
        #[cfg(feature = "engine-hana")]
        semantics: Some(&semantics::HANA),
        #[cfg(not(feature = "engine-hana"))]
        semantics: None,
    },
];

/// The profile of `e`. Engines that translate alike share one: TrexDB DuckDB's, PDW and Synapse
/// SQL Server's, SQLite extended SQLite's.
pub(crate) fn profile(e: Engine) -> &'static EngineProfile {
    use Engine as E;
    let i = match e {
        E::DuckDb | E::TrexDb => 0,
        E::PostgreSql => 1,
        E::SqlServer | E::Pdw | E::Synapse => 2,
        E::Sqlite | E::SqliteExtended => 3,
        E::Redshift => 4,
        E::Snowflake => 5,
        E::Oracle => 6,
        E::Spark => 7,
        E::BigQuery => 8,
        E::Hive => 9,
        E::Impala => 10,
        E::Netezza => 11,
        E::Iris => 12,
        E::Hana => 13,
    };
    &ENGINES[i]
}

/// The SqlRender target side of `e`: every SqlRender dialect has one ([`Engine::Hana`] is not
/// one).
#[cfg(feature = "sqlrender")]
pub(crate) fn target_side(e: Engine) -> &'static TargetSide {
    // Not a SqlRender dialect: `translate::context` rejects it before any target side is used.
    profile(e)
        .target
        .unwrap_or_else(|| unreachable!("HANA is a target of DuckDB input only"))
}

/// Every SqlRender target side once, e.g. to register each write dialect.
#[cfg(feature = "sqlrender")]
pub(crate) fn target_sides() -> impl Iterator<Item = &'static TargetSide> {
    ENGINES.iter().filter_map(|p| p.target)
}

/// The source side of `e`, if its SQL is read.
pub(crate) fn source_side(e: Engine) -> Option<&'static SourceSide> {
    profile(e).source.as_ref()
}

/// The engines `translate_from` reads, in the order its error lists them: the three it read
/// first (OHDSI SQL, HANA, DuckDB), then the others with a source side. Each engine with a
/// source side of its own is here (a test checks it); one built without its feature is not
/// read.
const SOURCES: [Engine; 5] = [
    Engine::SqlServer,
    Engine::Hana,
    Engine::DuckDb,
    Engine::PostgreSql,
    Engine::Oracle,
];

/// The engine `translate_from` reads by `name` ([`Engine::lookup`]: any case, spaces around
/// it ignored) and its source side: an engine of [`SOURCES`] with a source side of its own
/// (PDW, Synapse and TrexDB share another engine's, and are no source). Another name is
/// [`TranslateError::UnknownDialect`], listing the sources.
pub(crate) fn source_named(name: &str) -> Result<(Engine, &'static SourceSide), TranslateError> {
    let side =
        |e: Engine| source_side(e).filter(|_| SOURCES.contains(&e) && profile(e).engine == e);
    Engine::lookup(name)
        .ok()
        .and_then(|e| side(e).map(|side| (e, side)))
        .ok_or_else(|| {
            let valid: Vec<&str> = SOURCES
                .into_iter()
                .filter(|&e| side(e).is_some())
                .map(|e| e.name())
                .collect();
            TranslateError::UnknownDialect(format!(
                "{name} (valid source dialects: {})",
                valid.join(", ")
            ))
        })
}

/// How one engine's SQL translates into another's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Route {
    /// The SqlRender pipeline, reading with the source side's `compatible_reader`.
    Compatible,
    /// The source side's verified mappings for the target (`preserving_to`).
    Preserving,
    /// The proven translation (`exact_to`), which needs the target's catalog.
    Exact,
}

/// The route from `from` to `to` in `mode`; with no mode, the first of Compatible, Preserving
/// and Exact the pair has. A pair without one is the source side's [`no_route`] error. No
/// route writes HANA through plain polyglot: DuckDB to HANA is Exact only.
pub(crate) fn route(from: Engine, to: Engine, mode: Option<Mode>) -> Result<Route, TranslateError> {
    let Some(side) = source_side(from) else {
        return Err(no_route(from, to));
    };
    let compatible = side.compatible_reader.is_some() && Engine::all().contains(&to);
    let preserving = side.preserving_to.contains(to);
    let exact = side.exact(to).is_some() && has_exact_pairs(from);
    let found = match mode {
        None => [
            (compatible, Route::Compatible),
            (preserving, Route::Preserving),
            (exact, Route::Exact),
        ]
        .into_iter()
        .find_map(|(has, r)| has.then_some(r)),
        Some(Mode::Compatible) => compatible.then_some(Route::Compatible),
        Some(Mode::Preserving) => preserving.then_some(Route::Preserving),
        Some(Mode::Exact) => exact.then_some(Route::Exact),
    };
    found.ok_or_else(|| no_route(from, to))
}

/// Whether `from` may have an `Exact` pair at all: PDW and Synapse share SQL Server's profile
/// (its OHDSI reader, for Compatible mode), but no probe runs their SQL, so its `exact_to`
/// is not theirs.
fn has_exact_pairs(from: Engine) -> bool {
    !matches!(from, Engine::Pdw | Engine::Synapse)
}

/// The error for a pair without a route: [`TranslateError::Unsupported`] with the source
/// side's `no_route` construct (a generic one if it has none), naming the target.
pub(crate) fn no_route(from: Engine, to: Engine) -> TranslateError {
    let construct = match source_side(from).and_then(|side| side.no_route) {
        Some(construct) => construct.to_string(),
        None => format!(
            "{} to {} has no route",
            profile(from).display,
            profile(to).display
        ),
    };
    TranslateError::Unsupported {
        construct,
        target: to.name().to_string(),
    }
}

/// The source `transpile(sql, read, …)` translates as `translate_from` does, and how: the
/// engine whose `compatible_reader` is `read` (`"ohdsi"`) runs the SqlRender pipeline, the
/// engine whose `reader` is `read` and that has verified Preserving targets (`"hana"`) runs
/// those mappings. Any other `read` (`"tsql"`, `"duckdb"`, …) is plain polyglot: `None`.
pub(crate) fn transpile_source(read: &str) -> Option<(Engine, Route)> {
    ENGINES.iter().find_map(|p| {
        let side = p.source.as_ref()?;
        if side
            .compatible_reader
            .is_some_and(|r| r.eq_ignore_ascii_case(read))
        {
            Some((p.engine, Route::Compatible))
        } else if side.preserving_to != Targets::None && side.reader.eq_ignore_ascii_case(read) {
            Some((p.engine, Route::Preserving))
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The engine whose profile `e` shares.
    fn canonical(e: Engine) -> Engine {
        match e {
            Engine::TrexDb => Engine::DuckDb,
            Engine::Pdw | Engine::Synapse => Engine::SqlServer,
            Engine::SqliteExtended => Engine::Sqlite,
            other => other,
        }
    }

    #[test]
    fn every_engine_has_one_profile() {
        for e in Engine::ALL {
            let p = profile(e);
            assert_eq!(p.engine, canonical(e), "{}", e.name());
            assert!(std::ptr::eq(p, profile(canonical(e))), "{}", e.name());
            assert!(!p.display.is_empty(), "{}", e.name());
        }
        for (a, b) in [
            (Engine::TrexDb, Engine::DuckDb),
            (Engine::Pdw, Engine::SqlServer),
            (Engine::Synapse, Engine::SqlServer),
            (Engine::SqliteExtended, Engine::Sqlite),
        ] {
            assert!(std::ptr::eq(profile(a), profile(b)), "{}", a.name());
        }
        // Each entry of the table is some engine's profile, once.
        for (i, p) in ENGINES.iter().enumerate() {
            assert!(std::ptr::eq(profile(p.engine), p), "{}", p.engine.name());
            assert!(
                ENGINES[..i].iter().all(|q| q.engine != p.engine),
                "{}",
                p.engine.name()
            );
        }
    }

    #[test]
    fn stand_ins_are_the_engines_written_through_another_dialect() {
        let stand_ins: Vec<Engine> = ENGINES
            .iter()
            .filter(|p| p.stand_in)
            .map(|p| p.engine)
            .collect();
        assert_eq!(stand_ins, [Engine::Impala, Engine::Netezza, Engine::Iris]);
    }

    #[test]
    fn slugs_are_unique_and_plain() {
        let mut seen = std::collections::HashSet::new();
        for e in Engine::ALL {
            let slug = e.slug();
            assert!(
                !slug.is_empty() && slug.bytes().all(|b| b.is_ascii_lowercase()),
                "{slug}"
            );
            assert!(seen.insert(slug), "{slug} twice");
            assert_eq!(slug, e.name().replace(' ', ""));
        }
        assert_eq!(Engine::SqlServer.slug(), "sqlserver");
        assert_eq!(Engine::Hana.slug(), "hana");
    }

    #[cfg(feature = "sqlrender")]
    #[test]
    fn target_sides_are_the_sqlrender_profiles() {
        let writers: Vec<&str> = target_sides().map(|s| s.writer).collect();
        assert_eq!(
            writers,
            [
                "ohdsi-duckdb",
                "ohdsi-postgresql",
                "ohdsi-sqlserver",
                "ohdsi-sqlite",
                "ohdsi-redshift",
                "ohdsi-snowflake",
                "ohdsi-oracle",
                "ohdsi-spark",
                "ohdsi-bigquery",
                "ohdsi-hive",
                "ohdsi-impala",
                "ohdsi-netezza",
                "ohdsi-iris",
            ]
        );
        assert!(profile(Engine::Hana).target.is_none());
        for &e in Engine::all() {
            let side = target_side(e);
            assert!(
                target_sides().any(|s| std::ptr::eq(s, side)),
                "{}",
                e.name()
            );
        }
    }

    /// The routes of each pair whose engines are built (the source side of an engine without its
    /// feature is `None`, so its pairs have no route).
    #[test]
    fn source_sides_route_as_translate_from() {
        use Engine as E;
        let unsupported = |construct: &str, target: &str| {
            Err(TranslateError::Unsupported {
                construct: construct.to_string(),
                target: target.to_string(),
            })
        };
        let sources: Vec<Engine> = ENGINES
            .iter()
            .filter(|p| p.source.is_some())
            .map(|p| p.engine)
            .collect();
        let built: &[Engine] = &[
            #[cfg(feature = "engine-duckdb")]
            E::DuckDb,
            #[cfg(feature = "engine-postgresql")]
            E::PostgreSql,
            #[cfg(feature = "engine-tsql")]
            E::SqlServer,
            #[cfg(feature = "engine-oracle")]
            E::Oracle,
            #[cfg(feature = "engine-hana")]
            E::Hana,
        ];
        assert_eq!(sources, built);
        // `translate_from` reads each by its name, in any case.
        for &e in &sources {
            assert!(SOURCES.contains(&e), "{}", e.name());
            for name in [
                e.name().to_string(),
                format!(" {} ", e.name().to_uppercase()),
            ] {
                assert_eq!(source_named(&name).map(|(found, _)| found), Ok(e), "{name}");
            }
        }
        // Not an engine with a source side of its own.
        for name in ["mysql", "pdw", "synapse", "trexdb", "sqlite"] {
            assert!(
                matches!(source_named(name), Err(TranslateError::UnknownDialect(_))),
                "{name}"
            );
        }
        #[cfg(all(
            feature = "engine-duckdb",
            feature = "engine-postgresql",
            feature = "engine-tsql",
            feature = "engine-oracle",
            feature = "engine-hana"
        ))]
        assert_eq!(
            source_named("mysql").map(|(found, _)| found),
            Err(TranslateError::UnknownDialect(
                "mysql (valid source dialects: sql server, hana, duckdb, postgresql, oracle)"
                    .to_string()
            ))
        );

        #[cfg(any(feature = "engine-tsql", feature = "engine-hana"))]
        for &to in Engine::all() {
            #[cfg(feature = "engine-tsql")]
            assert_eq!(route(E::SqlServer, to, None), Ok(Route::Compatible));
            #[cfg(feature = "engine-hana")]
            assert_eq!(
                route(E::Hana, to, None).is_ok(),
                [E::PostgreSql, E::DuckDb, E::TrexDb].contains(&to),
                "{}",
                to.name()
            );
        }
        #[cfg(feature = "engine-hana")]
        assert_eq!(route(E::Hana, E::DuckDb, None), Ok(Route::Preserving));
        #[cfg(all(feature = "engine-hana", feature = "engine-duckdb"))]
        for to in [E::DuckDb, E::TrexDb] {
            assert_eq!(route(E::Hana, to, Some(Mode::Exact)), Ok(Route::Exact));
        }
        // The pairs among DuckDB, HANA and PostgreSQL are Exact (PostgreSQL has no other
        // route: it is not a `translate_from` source), where both engines are built.
        #[cfg(all(feature = "engine-hana", feature = "engine-postgresql"))]
        {
            assert_eq!(
                route(E::Hana, E::PostgreSql, Some(Mode::Exact)),
                Ok(Route::Exact)
            );
            assert_eq!(route(E::PostgreSql, E::Hana, None), Ok(Route::Exact));
        }
        #[cfg(all(feature = "engine-duckdb", feature = "engine-postgresql"))]
        for (from, to) in [
            (E::DuckDb, E::PostgreSql),
            (E::PostgreSql, E::DuckDb),
            (E::PostgreSql, E::TrexDb),
        ] {
            assert_eq!(route(from, to, None), Ok(Route::Exact), "{}", to.name());
        }
        assert_eq!(
            route(E::PostgreSql, E::Oracle, None),
            unsupported("PostgreSQL to Oracle has no route", "oracle")
        );
        #[cfg(feature = "engine-hana")]
        assert_eq!(
            route(E::Hana, E::Oracle, None),
            unsupported(
                "HANA input (no verified mappings for this target)",
                "oracle"
            )
        );
        // SQL Server to DuckDB and back is Exact where both are built; SQL Server's default
        // stays Compatible (OHDSI SQL).
        #[cfg(all(feature = "engine-duckdb", feature = "engine-tsql"))]
        {
            assert_eq!(route(E::DuckDb, E::SqlServer, None), Ok(Route::Exact));
            assert_eq!(
                route(E::SqlServer, E::DuckDb, Some(Mode::Exact)),
                Ok(Route::Exact)
            );
            assert!(route(E::SqlServer, E::PostgreSql, Some(Mode::Exact)).is_err());
        }
        // PDW and Synapse share SQL Server's profile: Compatible as before, never Exact.
        for from in [E::Pdw, E::Synapse] {
            #[cfg(feature = "engine-tsql")]
            assert_eq!(route(from, E::DuckDb, None), Ok(Route::Compatible));
            assert!(route(from, E::DuckDb, Some(Mode::Exact)).is_err());
        }
        #[cfg(all(feature = "engine-duckdb", feature = "engine-hana"))]
        {
            assert_eq!(route(E::DuckDb, E::Hana, None), Ok(Route::Exact));
            assert_eq!(
                route(E::DuckDb, E::Hana, Some(Mode::Exact)),
                Ok(Route::Exact)
            );
        }
        // DuckDB to HANA is Exact only: never HANA output through plain polyglot.
        #[cfg(feature = "engine-duckdb")]
        {
            let no_catalog = "DuckDB input without a HANA catalog (see translate_duckdb_to_hana)";
            assert_eq!(
                route(E::DuckDb, E::Hana, Some(Mode::Preserving)),
                unsupported(no_catalog, "hana")
            );
            // DuckDB to Oracle and back is Exact where both are built.
            #[cfg(feature = "engine-oracle")]
            {
                assert_eq!(route(E::DuckDb, E::Oracle, None), Ok(Route::Exact));
                assert_eq!(route(E::Oracle, E::DuckDb, None), Ok(Route::Exact));
                assert!(route(E::Oracle, E::PostgreSql, Some(Mode::Exact)).is_err());
            }
            #[cfg(not(feature = "engine-oracle"))]
            assert_eq!(
                route(E::DuckDb, E::Oracle, None),
                unsupported(no_catalog, "oracle")
            );
            assert_eq!(
                route(E::DuckDb, E::Snowflake, None),
                unsupported(no_catalog, "snowflake")
            );
        }
        for from in [E::SqlServer, E::Hana] {
            assert!(route(from, E::Hana, None).is_err(), "{}", from.name());
        }
        #[cfg(feature = "engine-hana")]
        assert_eq!(
            route(E::Hana, E::DuckDb, Some(Mode::Compatible)),
            unsupported(
                "HANA input (no verified mappings for this target)",
                "duckdb"
            )
        );
        #[cfg(not(all(feature = "engine-oracle", feature = "engine-duckdb")))]
        assert_eq!(
            route(E::Oracle, E::DuckDb, None),
            unsupported("Oracle to DuckDB has no route", "duckdb")
        );
        assert_eq!(
            route(E::Oracle, E::Hana, None),
            unsupported("Oracle to HANA has no route", "hana")
        );

        #[cfg(feature = "engine-tsql")]
        assert_eq!(
            transpile_source("OHDSI"),
            Some((E::SqlServer, Route::Compatible))
        );
        #[cfg(feature = "engine-hana")]
        assert_eq!(transpile_source("hana"), Some((E::Hana, Route::Preserving)));
        for read in ["tsql", "duckdb", "postgres"] {
            assert_eq!(transpile_source(read), None, "{read}");
        }
    }

    /// The readers the table names are the dialects `ast` registers under those names.
    #[cfg(feature = "sqlrender")]
    #[test]
    fn source_readers_are_the_registered_dialects() {
        let sql_server = source_side(Engine::SqlServer).unwrap();
        assert_eq!(
            sql_server.compatible_reader,
            Some(crate::ast::ohdsi_dialect::NAME)
        );
        assert_eq!(
            source_side(Engine::Hana).unwrap().reader,
            crate::ast::hana_dialect::NAME
        );
    }
}
