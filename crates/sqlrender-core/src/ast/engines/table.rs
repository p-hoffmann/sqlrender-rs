//! The engine table: one [`EngineProfile`] per engine.

use super::EngineProfile;
#[cfg(feature = "sqlrender")]
use super::TargetSide;
#[cfg(feature = "sqlrender")]
use crate::ast::profile as side;
use crate::engine::Engine;
use polyglot_sql::DialectType;

/// Every profile once: the 13 SqlRender target sides' engines, in the order their write
/// dialects are registered, then HANA.
pub(crate) static ENGINES: [EngineProfile; 14] = [
    EngineProfile {
        engine: Engine::DuckDb,
        display: "DuckDB",
        base: DialectType::DuckDB,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::DUCKDB),
    },
    EngineProfile {
        engine: Engine::PostgreSql,
        display: "PostgreSQL",
        base: DialectType::PostgreSQL,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::POSTGRESQL),
    },
    EngineProfile {
        engine: Engine::SqlServer,
        display: "SQL Server",
        base: DialectType::TSQL,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::SQLSERVER),
    },
    EngineProfile {
        engine: Engine::Sqlite,
        display: "SQLite",
        base: DialectType::SQLite,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::SQLITE),
    },
    EngineProfile {
        engine: Engine::Redshift,
        display: "Redshift",
        base: DialectType::Redshift,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::REDSHIFT),
    },
    EngineProfile {
        engine: Engine::Snowflake,
        display: "Snowflake",
        base: DialectType::Snowflake,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::SNOWFLAKE),
    },
    EngineProfile {
        engine: Engine::Oracle,
        display: "Oracle",
        base: DialectType::Oracle,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::ORACLE),
    },
    EngineProfile {
        engine: Engine::Spark,
        display: "Spark",
        base: DialectType::Spark,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::SPARK),
    },
    EngineProfile {
        engine: Engine::BigQuery,
        display: "BigQuery",
        base: DialectType::BigQuery,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::BIGQUERY),
    },
    EngineProfile {
        engine: Engine::Hive,
        display: "Hive",
        base: DialectType::Hive,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::HIVE),
    },
    // Written through polyglot's Hive, with the Impala writer's settings.
    EngineProfile {
        engine: Engine::Impala,
        display: "Impala",
        base: DialectType::Hive,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::IMPALA),
    },
    // Written through polyglot's PostgreSQL, with the Netezza writer's settings.
    EngineProfile {
        engine: Engine::Netezza,
        display: "Netezza",
        base: DialectType::PostgreSQL,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::NETEZZA),
    },
    // Written through polyglot's generic SQL, with the IRIS writer's settings.
    EngineProfile {
        engine: Engine::Iris,
        display: "IRIS",
        base: DialectType::Generic,
        #[cfg(feature = "sqlrender")]
        target: Some(&side::IRIS),
    },
    // Not a SqlRender dialect: no Compatible or Preserving writer.
    EngineProfile {
        engine: Engine::Hana,
        display: "HANA",
        base: DialectType::HANA,
        #[cfg(feature = "sqlrender")]
        target: None,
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
}
