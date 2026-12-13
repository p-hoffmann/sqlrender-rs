//! The `hana` read dialect: SAP HANA SQL in, every target out.

use sqlrender_core::{
    translate_from, ParamStyle, ParamType, TargetDialect, TranslateError, TranslateOptions,
};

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
    // ADD_DAYS is mapped for postgresql and duckdb only.
    let err = hana(r#"SELECT ADD_DAYS("d", 1) FROM "t""#, TargetDialect::Sqlite).unwrap_err();
    match &err {
        TranslateError::Unsupported { construct, target } => {
            assert!(construct.contains("ADD_DAYS"), "{err}");
            assert_eq!(target, "sqlite");
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
    assert!(err.to_string().contains("sqlite"), "{err}");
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

/// The targets the placeholder and parameter tests cover.
const TARGETS: [TargetDialect; 5] = [
    TargetDialect::PostgreSql,
    TargetDialect::DuckDb,
    TargetDialect::Snowflake,
    TargetDialect::BigQuery,
    TargetDialect::SqlServer,
];

fn cdm() -> TranslateOptions {
    TranslateOptions::new().with_schema_placeholder("SCHEMA", "cdm")
}

fn dollar() -> TranslateOptions {
    TranslateOptions::new().with_param_style(ParamStyle::Dollar)
}

/// `sql` read as HANA must give `want[i].1` on `want[i].0`; every mismatch is reported.
fn expect(sql: &str, opts: &TranslateOptions, want: &[(TargetDialect, &str)]) {
    let mut failures = Vec::new();
    for &(target, want) in want {
        let got = translate_from(sql, "hana", target.name(), opts);
        if got.as_deref() != Ok(want) {
            failures.push(format!(
                "{}:\n  want {want:?}\n  got  {got:?}",
                target.name()
            ));
        }
    }
    assert!(failures.is_empty(), "{sql}\n{}", failures.join("\n"));
}

/// `want` for PostgreSQL, DuckDB and Snowflake, `bigquery` and `sql_server` for the others.
fn five<'a>(
    want: &'a str,
    bigquery: &'a str,
    sql_server: &'a str,
) -> Vec<(TargetDialect, &'a str)> {
    TARGETS
        .iter()
        .map(|&t| {
            let w = match t {
                TargetDialect::BigQuery => bigquery,
                TargetDialect::SqlServer => sql_server,
                _ => want,
            };
            (t, w)
        })
        .collect()
}

#[test]
fn schema_placeholder_is_substituted_quoted() {
    expect(
        "SELECT * FROM $$SCHEMA$$.person",
        &cdm(),
        &five(
            r#"SELECT * FROM "cdm".person"#,
            "select * from `cdm`.person",
            "SELECT * FROM [cdm].person",
        ),
    );
    // A column qualified with the schema.
    expect(
        r#"SELECT $$SCHEMA$$."concept".domain_id FROM $$SCHEMA$$."concept""#,
        &cdm(),
        &five(
            r#"SELECT "cdm"."concept".domain_id FROM "cdm"."concept""#,
            "select `cdm`.`concept`.domain_id from `cdm`.`concept`",
            "SELECT [cdm].[concept].domain_id FROM [cdm].[concept]",
        ),
    );
}

#[test]
fn placeholder_before_quoted_name_with_colons() {
    expect(
        r#"SELECT "PERSON_ID" FROM $$SCHEMA$$."VIEW::GDM.CONSENT_BASE""#,
        &cdm(),
        &five(
            r#"SELECT "PERSON_ID" FROM "cdm"."VIEW::GDM.CONSENT_BASE""#,
            "select `PERSON_ID` from `cdm`.`VIEW::GDM.CONSENT_BASE`",
            "SELECT [PERSON_ID] FROM [cdm].[VIEW::GDM.CONSENT_BASE]",
        ),
    );
}

/// A placeholder without a value is kept as written, wherever the table is named.
#[test]
fn unknown_placeholder_is_kept_as_written() {
    expect(
        "SELECT * FROM $$OTHER$$.person",
        &cdm(),
        &five(
            "SELECT * FROM $$OTHER$$.person",
            "select * from $$OTHER$$.person",
            "SELECT * FROM $$OTHER$$.person",
        ),
    );
    expect(
        "INSERT INTO $$OTHER$$.t SELECT a FROM $$SCHEMA$$.s",
        &cdm(),
        &five(
            r#"INSERT INTO $$OTHER$$.t SELECT a FROM "cdm".s"#,
            "insert into $$OTHER$$.t select a from `cdm`.s",
            "INSERT INTO $$OTHER$$.t SELECT a FROM [cdm].s",
        ),
    );
}

/// `$$NAME$$` inside a string literal or a quoted identifier is text, not a placeholder.
#[test]
fn placeholder_in_literal_or_quoted_name_is_text() {
    expect(
        r#"SELECT "$$SCHEMA$$" FROM $$SCHEMA$$.t WHERE b = '$$SCHEMA$$'"#,
        &cdm(),
        &five(
            r#"SELECT "$$SCHEMA$$" FROM "cdm".t WHERE b = '$$SCHEMA$$'"#,
            "select `$$SCHEMA$$` from `cdm`.t where b = '$$SCHEMA$$'",
            "SELECT [$$SCHEMA$$] FROM [cdm].t WHERE b = '$$SCHEMA$$'",
        ),
    );
}

#[test]
fn question_mark_in_literal_is_not_a_parameter() {
    expect(
        "SELECT a FROM t WHERE a = ? AND b LIKE '%?%'",
        &dollar(),
        &five(
            "SELECT a FROM t WHERE a = $1 AND b LIKE '%?%'",
            "select a from t where a = $1 and b like '%?%'",
            "SELECT a FROM t WHERE a = @P1 AND b LIKE '%?%'",
        ),
    );
    expect(
        r#"SELECT "what?" FROM t WHERE c = 'what?' AND d = ?"#,
        &TranslateOptions::default(),
        &five(
            r#"SELECT "what?" FROM t WHERE c = 'what?' AND d = ?"#,
            "select `what?` from t where c = 'what?' and d = ?",
            "SELECT [what?] FROM t WHERE c = 'what?' AND d = ?",
        ),
    );
}

/// An escaped quote in a literal stays escaped (BigQuery and Snowflake spell it `\'`), and the
/// `?` in it stays text.
#[test]
fn escaped_literal_with_question_mark_is_kept() {
    let sql = "SELECT a FROM t WHERE b = 'it''s colou?r' AND c = ?";
    let mut want = five(
        "SELECT a FROM t WHERE b = 'it''s colou?r' AND c = $1",
        r"select a from t where b = 'it\'s colou?r' and c = $1",
        "SELECT a FROM t WHERE b = 'it''s colou?r' AND c = @P1",
    );
    for (target, w) in &mut want {
        if *target == TargetDialect::Snowflake {
            *w = r"SELECT a FROM t WHERE b = 'it\'s colou?r' AND c = $1";
        }
    }
    expect(sql, &dollar(), &want);
}

#[test]
#[ignore = "LIKE_REGEXPR mapping: Task 5"]
fn like_regexpr_search_text_is_kept() {
    let out = translate_from(
        "SELECT a FROM t WHERE b LIKE_REGEXPR 'it''s colou?r' FLAG 'i' AND c = ?",
        "hana",
        "postgresql",
        &dollar(),
    )
    .unwrap();
    assert!(out.contains("'it''s colou?r'"), "{out}");
    assert!(out.contains("c = $1"), "{out}");
    assert_eq!(out.matches('$').count(), 1, "{out}");
}

#[test]
fn dollar_params_numbered_in_order() {
    expect(
        "SELECT a FROM t WHERE b = ? AND c IN (?, ?)",
        &dollar(),
        &five(
            "SELECT a FROM t WHERE b = $1 AND c IN ($2, $3)",
            "select a from t where b = $1 and c in ($2, $3)",
            "SELECT a FROM t WHERE b = @P1 AND c IN (@P2, @P3)",
        ),
    );
    // Numbered in order of appearance, wherever the tree keeps the `WITH`.
    expect(
        "WITH c AS (SELECT a FROM t WHERE a = ?) SELECT a FROM c WHERE a = ?",
        &dollar(),
        &five(
            "WITH c AS (SELECT a FROM t WHERE a = $1) SELECT a FROM c WHERE a = $2",
            "with c as (select a from t where a = $1) select a from c where a = $2",
            "WITH c AS (SELECT a FROM t WHERE a = @P1) SELECT a FROM c WHERE a = @P2",
        ),
    );
    // Across statements.
    expect(
        "SELECT a FROM t WHERE a = ?; SELECT b FROM t WHERE b = ?",
        &dollar(),
        &[(
            TargetDialect::PostgreSql,
            "SELECT a FROM t WHERE a = $1;\nSELECT b FROM t WHERE b = $2",
        )],
    );
    // The default style keeps `?`.
    expect(
        "SELECT a FROM t WHERE b = ? AND c IN (?, ?)",
        &TranslateOptions::default(),
        &five(
            "SELECT a FROM t WHERE b = ? AND c IN (?, ?)",
            "select a from t where b = ? and c in (?, ?)",
            "SELECT a FROM t WHERE b = ? AND c IN (?, ?)",
        ),
    );
}

#[test]
fn date_param_is_cast() {
    let sql = "SELECT a FROM t WHERE d >= ? AND e < ? AND f = ? AND g = ?";
    let types = [
        ParamType::Date,
        ParamType::Timestamp,
        ParamType::Text,
        ParamType::Number,
    ];
    expect(
        sql,
        &dollar().with_param_types(types),
        &[(
            TargetDialect::DuckDb,
            "SELECT a FROM t WHERE d >= CAST($1 AS DATE) AND e < CAST($2 AS TIMESTAMP) AND f = $3 AND g = $4",
        )],
    );
    expect(
        sql,
        &TranslateOptions::new().with_param_types(types),
        &[(
            TargetDialect::DuckDb,
            "SELECT a FROM t WHERE d >= CAST(? AS DATE) AND e < CAST(? AS TIMESTAMP) AND f = ? AND g = ?",
        )],
    );
    // BigQuery: a timestamp without time zone is DATETIME, the type of OMOP's datetime columns
    // there (BigQuery cannot compare DATETIME with TIMESTAMP).
    expect(
        sql,
        &TranslateOptions::new().with_param_types(types),
        &[(
            TargetDialect::BigQuery,
            "select a from t where d >= cast(? as date) and e < cast(? as datetime) and f = ? and g = ?",
        )],
    );
}

/// T-SQL prints `LIMIT ? OFFSET ?` as `OFFSET ? ROWS FETCH NEXT ? ROWS ONLY`: plain `?` would
/// bind the limit and the offset swapped, so that is unsupported; numbered ones stay right.
#[test]
fn reordered_question_marks_are_unsupported() {
    let sql = "SELECT a FROM t ORDER BY a LIMIT ? OFFSET ?";
    let got = translate_from(sql, "hana", "sql server", &TranslateOptions::default());
    assert!(
        matches!(&got, Err(TranslateError::Unsupported { construct, target })
            if construct.contains("reordered") && target == "sql server"),
        "{got:?}"
    );
    let numbered = translate_from(sql, "hana", "sql server", &dollar()).unwrap();
    assert!(
        numbered.contains("OFFSET @P2 ROWS") && numbered.contains("NEXT @P1 ROWS"),
        "{numbered}"
    );
    // In order on a target that keeps `LIMIT … OFFSET`.
    expect(
        sql,
        &TranslateOptions::default(),
        &[(
            TargetDialect::PostgreSql,
            "SELECT a FROM t ORDER BY a NULLS FIRST LIMIT ? OFFSET ?",
        )],
    );
}

/// A numbered `$1` is not HANA; it would collide with the numbering of `?`.
#[test]
fn numbered_parameter_in_input_is_unsupported() {
    let err = translate_from(
        "SELECT a FROM t WHERE a = $1",
        "hana",
        "duckdb",
        &TranslateOptions::default(),
    )
    .unwrap_err();
    assert!(
        matches!(&err, TranslateError::Unsupported { construct, .. } if construct.contains("$1")),
        "{err:?}"
    );
}

/// The options for HANA input leave `translate` alone.
#[test]
fn hana_options_are_ignored_for_sql_server_input() {
    let opts = cdm()
        .with_param_style(ParamStyle::Dollar)
        .with_param_types([ParamType::Date]);
    let sql = "SELECT a FROM @schema.t WHERE b = 'x?'";
    for &target in &TARGETS {
        assert_eq!(
            translate_from(sql, "sql server", target.name(), &opts),
            translate_from(
                sql,
                "sql server",
                target.name(),
                &TranslateOptions::default()
            ),
            "{}",
            target.name()
        );
    }
}
