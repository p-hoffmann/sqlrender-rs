use crate::error::TranslateError;
use std::str::FromStr;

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
    /// SAP HANA: a target only for DuckDB input ([`SourceDialect::DuckDb`], through
    /// [`crate::translate_duckdb_to_hana()`]). It is not a SqlRender dialect: it is not in
    /// [`TargetDialect::all()`], [`TargetDialect::from_name`] does not know it, and OHDSI SQL
    /// and HANA input do not translate to it.
    Hana,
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

/// Dialects the translator supports end to end (every SqlRender dialect): each meets the
/// gate (at most 5% of its SqlRender test and pattern cases fail for a reason other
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
            Self::Hana => "hana",
        }
    }

    /// Case-insensitive lookup by SqlRender name, among [`TargetDialect::all()`].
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

    /// Every SqlRender dialect, in SqlRender's order ([`TargetDialect::Hana`] is not one).
    pub fn all() -> &'static [TargetDialect] {
        &ALL
    }
}

pub fn supported_dialects() -> &'static [TargetDialect] {
    &SUPPORTED
}

/// The dialect [`crate::translate_from()`] reads, by [`SourceDialect::name`]; it parses from
/// that name (`"hana".parse::<SourceDialect>()`). DuckDB input translates to HANA only, through
/// [`crate::translate_duckdb_to_hana()`], which needs the HANA catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceDialect {
    /// OHDSI SQL: T-SQL with SqlRender's `@parameters`, as [`crate::translate()`] reads it.
    SqlServer,
    /// SAP HANA SQL.
    Hana,
    /// DuckDB SQL, pushed down to SAP HANA (see [`crate::translate_duckdb_to_hana()`]).
    DuckDb,
}

const SOURCES: [SourceDialect; 3] = [
    SourceDialect::SqlServer,
    SourceDialect::Hana,
    SourceDialect::DuckDb,
];

/// The only target of DuckDB input.
const DUCKDB_TARGETS: [TargetDialect; 1] = [TargetDialect::Hana];

impl SourceDialect {
    /// The dialect's name: `"sql server"`, `"hana"` or `"duckdb"`.
    pub fn name(&self) -> &'static str {
        match self {
            Self::SqlServer => "sql server",
            Self::Hana => "hana",
            Self::DuckDb => "duckdb",
        }
    }

    /// Every source dialect, in the order of the enum.
    pub fn all() -> &'static [SourceDialect] {
        &SOURCES
    }

    /// The targets this source translates to: every supported dialect for OHDSI SQL;
    /// PostgreSQL, DuckDB and TrexDB for HANA, the targets whose HANA mappings are verified
    /// against HANA (every other target is [`crate::TranslateError::Unsupported`]); HANA alone
    /// for DuckDB.
    pub fn targets(&self) -> &'static [TargetDialect] {
        match self {
            Self::SqlServer => supported_dialects(),
            Self::Hana => &crate::ast::hana_dialect::VERIFIED_TARGETS,
            Self::DuckDb => &DUCKDB_TARGETS,
        }
    }
}

impl FromStr for SourceDialect {
    type Err = TranslateError;

    /// Case-insensitive lookup by [`SourceDialect::name`].
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let wanted = s.trim().to_ascii_lowercase();
        SOURCES
            .iter()
            .copied()
            .find(|d| d.name() == wanted)
            .ok_or_else(|| {
                let valid: Vec<&str> = SOURCES.iter().map(|d| d.name()).collect();
                TranslateError::UnknownDialect(format!(
                    "{s} (valid source dialects: {})",
                    valid.join(", ")
                ))
            })
    }
}

/// What [`crate::translate()`] with the global session id puts in front of a temp table's
/// name (without its `#`) on `target` when it prefixes temp tables, as the targets that
/// emulate them and Snowflake do: `<schema>.<session id>`, or the session id alone without a
/// schema; `""` on the other targets, which keep the name. SqlRender's
/// `getTempTablePrefix()` takes no target and returns the session id:
/// `temp_table_prefix(TargetDialect::Oracle, None)`.
pub fn temp_table_prefix(target: TargetDialect, temp_emulation_schema: Option<&str>) -> String {
    use crate::ast::profile::{profile, TempStrategy};
    // Not a SqlRender dialect: OHDSI SQL does not translate to it.
    if target == TargetDialect::Hana {
        return String::new();
    }
    // Snowflake's temp tables are its own, but SqlRender names them as an emulating target
    // does (see `ast::transforms::snowflake`).
    let prefixed = target == TargetDialect::Snowflake
        || matches!(profile(target).temp, TempStrategy::Emulated { .. });
    if !prefixed {
        return String::new();
    }
    let session = crate::options::global_session_id();
    // An empty schema is no schema, as in `translate`.
    match temp_emulation_schema.filter(|s| !s.is_empty()) {
        Some(schema) => format!("{schema}.{session}"),
        None => session.to_string(),
    }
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

    /// HANA is a target of DuckDB input only.
    #[test]
    fn hana_is_a_target_of_duckdb_only() {
        assert!(!TargetDialect::all().contains(&TargetDialect::Hana));
        assert!(!supported_dialects().contains(&TargetDialect::Hana));
        assert!(matches!(
            TargetDialect::from_name("hana"),
            Err(TranslateError::UnknownDialect(_))
        ));
        assert_eq!(SourceDialect::DuckDb.targets(), &[TargetDialect::Hana]);
        for source in [SourceDialect::SqlServer, SourceDialect::Hana] {
            assert!(!source.targets().contains(&TargetDialect::Hana));
        }
        assert_eq!(
            "DuckDB".parse::<SourceDialect>().unwrap(),
            SourceDialect::DuckDb
        );
        assert_eq!(temp_table_prefix(TargetDialect::Hana, Some("scratch")), "");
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

    /// Recorded from SqlRender 1.20.0: `translate("SELECT * INTO #foo FROM bar;", d,
    /// tempEmulationSchema)` writes `#foo` as `<prefix>foo`.
    #[test]
    fn temp_table_prefix_per_dialect() {
        let sid = crate::global_session_id();
        assert_eq!(temp_table_prefix(TargetDialect::Oracle, None), sid);
        assert_eq!(
            temp_table_prefix(TargetDialect::Oracle, Some("scratch")),
            format!("scratch.{sid}")
        );
        assert_eq!(temp_table_prefix(TargetDialect::Oracle, Some("")), sid);
        for d in [
            TargetDialect::Impala,
            TargetDialect::BigQuery,
            TargetDialect::Spark,
            TargetDialect::Snowflake,
            TargetDialect::Iris,
        ] {
            assert_eq!(temp_table_prefix(d, None), sid, "{}", d.name());
            assert_eq!(
                temp_table_prefix(d, Some("scratch")),
                format!("scratch.{sid}"),
                "{}",
                d.name()
            );
        }
        for d in [
            TargetDialect::PostgreSql,
            TargetDialect::SqlServer,
            TargetDialect::DuckDb,
            TargetDialect::Hive,
        ] {
            assert_eq!(temp_table_prefix(d, Some("scratch")), "", "{}", d.name());
            assert_eq!(temp_table_prefix(d, None), "", "{}", d.name());
        }
    }

    /// The prefix is what `translate` really writes.
    #[test]
    fn temp_table_prefix_matches_translate() {
        let opts = crate::TranslateOptions::new().with_temp_emulation_schema("scratch");
        for &d in TargetDialect::all() {
            let prefix = temp_table_prefix(d, Some("scratch"));
            let out = crate::translate("SELECT * INTO #foo FROM bar;", d, &opts).unwrap();
            if prefix.is_empty() {
                let sid = crate::global_session_id();
                assert!(!out.contains(sid), "{}: {out}", d.name());
            } else {
                assert!(out.contains(&format!("{prefix}foo")), "{}: {out}", d.name());
            }
        }
    }

    #[test]
    fn polyglot_links() {
        let out =
            polyglot_sql::transpile_by_name("SELECT TOP 1 a FROM t", "tsql", "duckdb").unwrap();
        assert_eq!(out, vec!["SELECT a FROM t LIMIT 1".to_string()]);
    }
}
