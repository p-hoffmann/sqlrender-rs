//! [`Engine`]: one database engine, named as OHDSI SqlRender names it.

use crate::error::TranslateError;

/// A database engine, named exactly as in OHDSI SqlRender (`TargetDialect` is the same type).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Engine {
    SqlServer,
    Oracle,
    PostgreSql,
    Pdw,
    Impala,
    Netezza,
    BigQuery,
    Spark,
    Sqlite,
    Redshift,
    Hive,
    SqliteExtended,
    DuckDb,
    Snowflake,
    Synapse,
    Iris,
    TrexDb,
    /// SAP HANA: a target in `Exact` mode only (DuckDB input through
    /// `translate_duckdb_to_hana`, PostgreSQL input). It is not a SqlRender dialect: it is not in
    /// [`Engine::all()`], [`Engine::from_name`] does not know it, and OHDSI SQL and HANA input
    /// do not translate to it.
    Hana,
}

/// Every SqlRender dialect, in SqlRender's order.
const SQLRENDER: [Engine; 17] = [
    Engine::SqlServer,
    Engine::Oracle,
    Engine::PostgreSql,
    Engine::Pdw,
    Engine::Impala,
    Engine::Netezza,
    Engine::BigQuery,
    Engine::Spark,
    Engine::Sqlite,
    Engine::Redshift,
    Engine::Hive,
    Engine::SqliteExtended,
    Engine::DuckDb,
    Engine::Snowflake,
    Engine::Synapse,
    Engine::Iris,
    Engine::TrexDb,
];

impl Engine {
    /// Every engine: the SqlRender dialects in SqlRender's order, then [`Engine::Hana`].
    pub const ALL: [Engine; 18] = [
        Engine::SqlServer,
        Engine::Oracle,
        Engine::PostgreSql,
        Engine::Pdw,
        Engine::Impala,
        Engine::Netezza,
        Engine::BigQuery,
        Engine::Spark,
        Engine::Sqlite,
        Engine::Redshift,
        Engine::Hive,
        Engine::SqliteExtended,
        Engine::DuckDb,
        Engine::Snowflake,
        Engine::Synapse,
        Engine::Iris,
        Engine::TrexDb,
        Engine::Hana,
    ];

    /// The exact SqlRender dialect name (`"hana"` for [`Engine::Hana`]).
    pub fn name(&self) -> &'static str {
        match self {
            Self::SqlServer => "sql server",
            Self::Oracle => "oracle",
            Self::PostgreSql => "postgresql",
            Self::Pdw => "pdw",
            Self::Impala => "impala",
            Self::Netezza => "netezza",
            Self::BigQuery => "bigquery",
            Self::Spark => "spark",
            Self::Sqlite => "sqlite",
            Self::Redshift => "redshift",
            Self::Hive => "hive",
            Self::SqliteExtended => "sqlite extended",
            Self::DuckDb => "duckdb",
            Self::Snowflake => "snowflake",
            Self::Synapse => "synapse",
            Self::Iris => "iris",
            Self::TrexDb => "trexdb",
            Self::Hana => "hana",
        }
    }

    /// [`Engine::name`] without spaces (`"sqlserver"`, `"sqliteextended"`): lower case
    /// letters only, for file names, environment variables and report lines.
    pub fn slug(self) -> &'static str {
        match self {
            Self::SqlServer => "sqlserver",
            Self::SqliteExtended => "sqliteextended",
            other => other.name(),
        }
    }

    /// Case-insensitive lookup by SqlRender name, among [`Engine::all()`].
    pub fn from_name(s: &str) -> Result<Self, TranslateError> {
        find(s, &SQLRENDER, "valid dialects")
    }

    /// Case-insensitive lookup by [`Engine::name`], among every engine ([`Engine::ALL`],
    /// `"hana"` included).
    pub fn lookup(name: &str) -> Result<Self, TranslateError> {
        find(name, &Engine::ALL, "valid engines")
    }

    /// Every SqlRender dialect, in SqlRender's order ([`Engine::Hana`] is not one).
    pub fn all() -> &'static [Engine] {
        &SQLRENDER
    }
}

/// The engine of `among` named `s` (case-insensitive, trimmed), or an error that lists the
/// names of `among` after `label`.
fn find(s: &str, among: &[Engine], label: &str) -> Result<Engine, TranslateError> {
    let wanted = s.trim().to_ascii_lowercase();
    among
        .iter()
        .copied()
        .find(|d| d.name() == wanted)
        .ok_or_else(|| {
            let valid: Vec<&str> = among.iter().map(|d| d.name()).collect();
            TranslateError::UnknownDialect(format!("{s} ({label}: {})", valid.join(", ")))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_is_the_sqlrender_dialects_then_hana() {
        assert_eq!(&Engine::ALL[..17], Engine::all());
        assert_eq!(Engine::ALL[17], Engine::Hana);
    }

    #[test]
    fn lookup_knows_every_engine() {
        for e in Engine::ALL {
            assert_eq!(Engine::lookup(e.name()).unwrap(), e);
            assert_eq!(Engine::lookup(&e.name().to_ascii_uppercase()).unwrap(), e);
        }
        assert_eq!(Engine::lookup(" HANA ").unwrap(), Engine::Hana);
        let err = Engine::lookup("mysql").unwrap_err();
        assert!(matches!(err, TranslateError::UnknownDialect(_)));
        let msg = err.to_string();
        assert!(msg.contains("mysql (valid engines: sql server, "), "{msg}");
        assert!(msg.contains(", trexdb, hana)"), "{msg}");
    }

    #[test]
    fn from_name_knows_sqlrender_names_only() {
        assert!(Engine::from_name("hana").is_err());
        let msg = Engine::from_name("mysql").unwrap_err().to_string();
        assert!(msg.contains("mysql (valid dialects: sql server, "), "{msg}");
        assert!(!msg.contains("hana"), "{msg}");
    }
}
