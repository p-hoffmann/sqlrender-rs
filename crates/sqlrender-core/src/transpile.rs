//! The general sqlglot-style API: `transpile(sql, read, write)`.

use crate::error::TranslateError;
use crate::translate::guarded;

/// Transpiles `sql` from dialect `read` to dialect `write`, one output string per statement,
/// like sqlglot's `transpile`.
///
/// `read` and `write` are sqlglot dialect names as polyglot knows them (`"tsql"`, `"duckdb"`,
/// `"postgres"`, `"generic"`, ...); an unknown name is [`TranslateError::UnknownDialect`].
/// No OHDSI transforms run, except when `read == "ohdsi"`: then the SqlRender pipeline runs
/// and `write` is a SqlRender dialect name (`"duckdb"`, `"postgresql"`, `"trexdb"`; the
/// dialects [`crate::supported_dialects`] lists). Other `write` names with `read == "ohdsi"`
/// are [`TranslateError::UnsupportedDialect`] (or `UnknownDialect` if SqlRender has no such
/// dialect). In that mode the session id is the process-global one and no temp prefix is set.
pub fn transpile(sql: &str, read: &str, write: &str) -> Result<Vec<String>, TranslateError> {
    guarded(|| crate::ast::transpile_general(sql, read, write))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tsql_to_duckdb() {
        assert_eq!(
            transpile("SELECT TOP 1 a FROM t", "tsql", "duckdb").unwrap(),
            vec!["SELECT a FROM t LIMIT 1"]
        );
    }

    #[test]
    fn multiple_statements() {
        assert_eq!(
            transpile("SELECT 1; SELECT 2", "tsql", "generic").unwrap(),
            vec!["SELECT 1", "SELECT 2"]
        );
    }

    #[test]
    fn unknown_dialect() {
        assert_eq!(
            transpile("SELECT 1", "tsql", "nope"),
            Err(TranslateError::UnknownDialect("nope".into()))
        );
        assert_eq!(
            transpile("SELECT 1", "nope", "duckdb"),
            Err(TranslateError::UnknownDialect("nope".into()))
        );
    }

    #[test]
    fn parse_error() {
        assert!(matches!(
            transpile("SELECT FROM FROM", "tsql", "duckdb"),
            Err(TranslateError::Parse { .. })
        ));
    }

    #[test]
    fn ohdsi_applies_pipeline() {
        let plain = transpile("SELECT DATEADD(day, 1, a) FROM t", "tsql", "duckdb").unwrap();
        let ohdsi = transpile("SELECT DATEADD(day, 1, a) FROM t", "ohdsi", "duckdb").unwrap();
        assert_ne!(plain, ohdsi);
        assert_eq!(
            ohdsi,
            vec![crate::translate_single_statement(
                "SELECT DATEADD(day, 1, a) FROM t",
                crate::TargetDialect::DuckDb,
                &Default::default()
            )
            .unwrap()]
        );
    }

    #[test]
    fn ohdsi_unsupported_write() {
        assert_eq!(
            transpile("SELECT 1", "ohdsi", "oracle"),
            Err(TranslateError::UnsupportedDialect("oracle".into()))
        );
        assert!(matches!(
            transpile("SELECT 1", "ohdsi", "nope"),
            Err(TranslateError::UnknownDialect(_))
        ));
    }
}
