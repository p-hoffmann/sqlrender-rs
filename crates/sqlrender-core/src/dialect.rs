use crate::error::TranslateError;

/// Target dialects, named exactly as in OHDSI SqlRender.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TargetDialect {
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
}

const ALL: [TargetDialect; 17] = [
    TargetDialect::SqlServer,
    TargetDialect::Oracle,
    TargetDialect::PostgreSql,
    TargetDialect::Pdw,
    TargetDialect::Impala,
    TargetDialect::Netezza,
    TargetDialect::BigQuery,
    TargetDialect::Spark,
    TargetDialect::Sqlite,
    TargetDialect::Redshift,
    TargetDialect::Hive,
    TargetDialect::SqliteExtended,
    TargetDialect::DuckDb,
    TargetDialect::Snowflake,
    TargetDialect::Synapse,
    TargetDialect::Iris,
    TargetDialect::TrexDb,
];

/// Dialects the translator currently supports end to end (all of them): each meets its
/// milestone gate (at most 5% of its SqlRender test and pattern cases fail for a reason other
/// than invalid input, an accepted, equivalent spelling, or a deliberate difference where
/// SqlRender's recorded output is wrong; `fixtures/sqlrender/known_failures.toml` documents the
/// kinds).
const SUPPORTED: [TargetDialect; 17] = [
    TargetDialect::DuckDb,
    TargetDialect::TrexDb,
    TargetDialect::PostgreSql,
    TargetDialect::SqlServer,
    TargetDialect::Pdw,
    TargetDialect::Synapse,
    TargetDialect::Sqlite,
    TargetDialect::SqliteExtended,
    TargetDialect::Redshift,
    TargetDialect::Snowflake,
    TargetDialect::Oracle,
    TargetDialect::Spark,
    TargetDialect::BigQuery,
    TargetDialect::Hive,
    TargetDialect::Impala,
    TargetDialect::Netezza,
    TargetDialect::Iris,
];

impl TargetDialect {
    /// The exact SqlRender dialect name.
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
        }
    }

    /// Case-insensitive lookup by SqlRender name.
    pub fn from_name(s: &str) -> Result<Self, TranslateError> {
        let wanted = s.trim().to_ascii_lowercase();
        ALL.iter()
            .copied()
            .find(|d| d.name() == wanted)
            .ok_or_else(|| {
                let valid: Vec<&str> = ALL.iter().map(|d| d.name()).collect();
                TranslateError::UnknownDialect(format!(
                    "{s} (valid dialects: {})",
                    valid.join(", ")
                ))
            })
    }

    pub fn all() -> &'static [TargetDialect] {
        &ALL
    }
}

pub fn supported_dialects() -> &'static [TargetDialect] {
    &SUPPORTED
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialect_names_roundtrip() {
        for d in TargetDialect::all() {
            assert_eq!(TargetDialect::from_name(d.name()).unwrap(), *d);
        }
        assert_eq!(TargetDialect::all().len(), 17);
    }

    #[test]
    fn unknown_dialect_errors() {
        let err = TargetDialect::from_name("mysql").unwrap_err();
        assert!(matches!(err, TranslateError::UnknownDialect(_)));
        let msg = err.to_string();
        for d in TargetDialect::all() {
            assert!(msg.contains(d.name()), "missing {} in {msg}", d.name());
        }
    }

    #[test]
    fn polyglot_links() {
        let out =
            polyglot_sql::transpile_by_name("SELECT TOP 1 a FROM t", "tsql", "duckdb").unwrap();
        assert_eq!(out, vec!["SELECT a FROM t LIMIT 1".to_string()]);
    }
}
