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
/// dialect).
///
/// With `read == "ohdsi"` the input goes through exactly what [`crate::translate()`] does
/// (SqlRender's statement splitting, hint comments, statement expansion, then the pipeline),
/// with [`crate::TranslateOptions::default`]: the process-global session id and no temp
/// emulation schema. The result has one string per input statement, without a terminating
/// `;`. A statement the target needs as several (e.g. `SELECT … INTO #t FROM …`, which is
/// followed by `ANALYZE t`) stays one string holding all of them, joined as `translate` joins
/// them. The names of the internal OHDSI dialects are not accepted anywhere else.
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
    fn ohdsi_goes_through_the_translate_path() {
        let sql =
            "--HINT DISTRIBUTE_ON_KEY(a)\nSELECT a INTO #x FROM t; SELECT ISNULL(b, 0) FROM u;";
        let (expected, _) = crate::translate::translate_statements(
            sql,
            crate::TargetDialect::PostgreSql,
            &Default::default(),
        )
        .unwrap();
        let got = transpile(sql, "ohdsi", "postgresql").unwrap();
        assert_eq!(got, expected);
        assert_eq!(
            got,
            vec![
                "--HINT DISTRIBUTE_ON_KEY(a)\nCREATE TEMPORARY TABLE x AS SELECT a FROM t;\nANALYZE x"
                    .to_string(),
                "SELECT COALESCE(b, 0) FROM u".to_string(),
            ]
        );
    }

    #[test]
    fn internal_dialect_names_are_unknown() {
        for name in ["ohdsi-duckdb", "ohdsi-postgresql", "OHDSI"] {
            assert_eq!(
                transpile("SELECT 1", "tsql", name),
                Err(TranslateError::UnknownDialect(name.into()))
            );
        }
        assert_eq!(
            transpile("SELECT 1", "ohdsi-duckdb", "duckdb"),
            Err(TranslateError::UnknownDialect("ohdsi-duckdb".into()))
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
