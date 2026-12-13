//! The `hana` read dialect: SAP HANA SQL in, every target out.

use sqlrender_core::{translate_from, TargetDialect, TranslateError, TranslateOptions};

fn hana(sql: &str, target: TargetDialect) -> Result<String, TranslateError> {
    translate_from(sql, "hana", target.name(), &TranslateOptions::default())
}

/// A plain query with quoted names reads the same from HANA as from SQL Server.
#[test]
fn hana_identity_select() {
    let sql = r#"SELECT "a" FROM "s"."t" WHERE "b" = 1"#;
    let opts = TranslateOptions::default();
    let mut failures = Vec::new();
    for &target in TargetDialect::all() {
        let want = translate_from(sql, "sql server", target.name(), &opts);
        let got = hana(sql, target);
        if got != want {
            failures.push(format!(
                "{}: sql server {want:?}, hana {got:?}",
                target.name()
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A HANA built-in without a verified mapping for the target is an error naming it, never
/// passed through.
#[test]
fn unmapped_hana_function_is_unsupported() {
    let err = hana(r#"SELECT ADD_DAYS("d", 1) FROM "t""#, TargetDialect::DuckDb).unwrap_err();
    match &err {
        TranslateError::Unsupported { construct, target } => {
            assert!(construct.contains("ADD_DAYS"), "{err}");
            assert_eq!(target, "duckdb");
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
    assert!(err.to_string().contains("duckdb"), "{err}");
}

#[test]
fn hana_statements_are_joined_like_translate() {
    let out = hana(
        "SELECT 1 FROM \"t\"; SELECT 2 FROM \"t\";",
        TargetDialect::PostgreSql,
    )
    .unwrap();
    assert_eq!(out, "SELECT 1 FROM \"t\";\nSELECT 2 FROM \"t\";");
}

#[test]
fn hana_syntax_error_is_parse_error() {
    let err = hana("SELECT 1; SELECT FROM WHERE (", TargetDialect::DuckDb).unwrap_err();
    assert!(
        matches!(err, TranslateError::Parse { statement: 2, .. }),
        "{err:?}"
    );
}

/// Statement kinds outside the HANA path's list are rejected on every target, never passed
/// through.
#[test]
fn unlisted_statement_kinds_are_unsupported() {
    for sql in [
        "SET SCHEMA s",
        "CREATE PROCEDURE p AS BEGIN SELECT 1 FROM DUMMY; END",
    ] {
        for &target in TargetDialect::all() {
            let got = translate_from(sql, "hana", target.name(), &TranslateOptions::default());
            match &got {
                Err(TranslateError::Unsupported {
                    construct,
                    target: t,
                }) => {
                    assert!(construct.contains("statement"), "{sql}: {construct}");
                    assert_eq!(t, target.name());
                }
                other => panic!(
                    "{sql} ({}): expected Unsupported, got {other:?}",
                    target.name()
                ),
            }
        }
    }
}
