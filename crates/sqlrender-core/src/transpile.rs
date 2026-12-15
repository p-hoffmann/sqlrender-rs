//! The general sqlglot-style API: `transpile(sql, read, write)`.

use crate::error::TranslateError;
use crate::translate::guarded;

/// Transpiles `sql` from dialect `read` to dialect `write`, one output string per statement,
/// like sqlglot's `transpile`.
///
/// `read` and `write` are sqlglot dialect names as polyglot knows them (`"tsql"`, `"duckdb"`,
/// `"postgres"`, `"generic"`, ...); an unknown name is [`TranslateError::UnknownDialect`].
/// No OHDSI transforms run, except when `read == "ohdsi"`: then the SqlRender pipeline runs
/// and `write` is a SqlRender dialect name (`"duckdb"`, `"sql server"`, …; the dialects
/// [`crate::supported_dialects`] lists: all of them). A `write` name SqlRender has no dialect
/// for (such as `"pwd"`) is [`TranslateError::UnknownDialect`].
///
/// With `read == "ohdsi"` the input goes through exactly what [`crate::translate()`] does
/// (SqlRender's statement splitting, hint comments, statement expansion, then the pipeline),
/// with [`crate::TranslateOptions::default`]: the process-global session id and no temp
/// emulation schema. The result has one string per input statement the target keeps: a
/// statement the target drops entirely (such as Snowflake's `UPDATE STATISTICS`) has no string,
/// so the result can be shorter than the input. Each string is what
/// [`crate::translate_single_statement`] gives for its statement: without a terminating `;`,
/// except that an Oracle PL/SQL block keeps the `;` after its `END`. A statement the target
/// needs as several (e.g. `SELECT … INTO #t FROM …`, which is followed by `ANALYZE t`) stays
/// one string holding all of them, joined as `translate` joins them. The names of the internal
/// OHDSI dialects are not accepted anywhere else.
///
/// `read == "hana"` is SAP HANA SQL read as [`crate::translate_from()`]`(sql, "hana", write, …)`
/// reads it, with `write` a SqlRender dialect name, one string per input statement; a HANA
/// construct without a verified translation, and every target but PostgreSQL, DuckDB and
/// TrexDB, is [`TranslateError::Unsupported`]. HANA as `write` is
/// [`TranslateError::Unsupported`]: polyglot's HANA output is not verified.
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
    fn hana_reads_as_translate_from() {
        assert_eq!(
            transpile(
                "SELECT \"a\" FROM \"t\"; SELECT 2 FROM \"t\"",
                "hana",
                "postgresql"
            )
            .unwrap(),
            vec!["SELECT \"a\" FROM \"t\"", "SELECT 2 FROM \"t\""]
        );
        assert!(matches!(
            transpile("SET SCHEMA s", "hana", "duckdb"),
            Err(TranslateError::Unsupported { .. })
        ));
        assert!(matches!(
            transpile("SELECT MY_UDF(d) FROM t", "hana", "duckdb"),
            Err(TranslateError::Unsupported { .. })
        ));
        // `write` is a SqlRender dialect name, as with `read == "ohdsi"`.
        assert!(matches!(
            transpile("SELECT 1", "hana", "tsql"),
            Err(TranslateError::UnknownDialect(_))
        ));
    }

    /// HANA output is not verified: only reading HANA is.
    #[test]
    fn hana_is_not_a_write_dialect() {
        for read in ["postgres", "tsql", "duckdb"] {
            for write in ["hana", "HANA", "saphana"] {
                assert!(
                    matches!(
                        transpile("SELECT 1", read, write),
                        Err(TranslateError::Unsupported { .. })
                    ),
                    "{read} -> {write}"
                );
            }
        }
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

    /// The same strings as `translate_single_statement`, statement by statement: Oracle blocks
    /// end in `END;`, and a dropped statement has no string.
    #[test]
    fn ohdsi_matches_translate_single_statement() {
        let stmts = [
            "IF OBJECT_ID('t', 'U') IS NOT NULL DROP TABLE t",
            "SELECT a FROM t",
            "IF OBJECT_ID('u', 'U') IS NULL CREATE TABLE u (x INT)",
        ];
        let got = transpile(&stmts.join(";\n"), "ohdsi", "oracle").unwrap();
        let expected: Vec<String> = stmts
            .iter()
            .map(|s| {
                crate::translate_single_statement(
                    s,
                    crate::TargetDialect::Oracle,
                    &Default::default(),
                )
                .unwrap()
            })
            .collect();
        assert_eq!(got, expected);
        assert!(got[0].ends_with("END;"), "{}", got[0]);
        assert_eq!(got[1], "SELECT a FROM t");
        assert!(got[2].ends_with("END;"), "{}", got[2]);

        let dropped = "UPDATE STATISTICS t";
        assert_eq!(
            crate::translate_single_statement(
                dropped,
                crate::TargetDialect::Snowflake,
                &Default::default()
            )
            .unwrap(),
            ""
        );
        assert_eq!(
            transpile(
                &format!("SELECT 1;\n{dropped};\nSELECT 2;"),
                "ohdsi",
                "snowflake"
            )
            .unwrap(),
            vec!["SELECT 1", "SELECT 2"]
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
    fn ohdsi_write() {
        // Every SqlRender dialect is supported.
        assert_eq!(
            transpile("SELECT 1", "ohdsi", "iris"),
            Ok(vec!["SELECT 1".to_string()])
        );
        assert!(matches!(
            transpile("SELECT 1", "ohdsi", "nope"),
            Err(TranslateError::UnknownDialect(_))
        ));
    }
}
