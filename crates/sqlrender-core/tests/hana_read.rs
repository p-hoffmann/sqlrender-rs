//! The `hana` read dialect: SAP HANA SQL in, every target out.

use sqlrender_core::{
    translate_from, ParamStyle, ParamType, TargetDialect, TranslateError, TranslateOptions,
};

fn hana(sql: &str, target: TargetDialect) -> Result<String, TranslateError> {
    translate_from(sql, "hana", target.name(), &TranslateOptions::default())
}

/// Targets that read HANA at all: every one but those written by an unverified relative of
/// the PostgreSQL or DuckDB generator (see `relatives_of_verified_targets_are_rejected`).
fn hana_targets() -> impl Iterator<Item = TargetDialect> {
    TargetDialect::all()
        .iter()
        .copied()
        .filter(|t| *t != TargetDialect::Netezza)
}

/// Netezza is written by PostgreSQL's generator, which polyglot would give the HANA mappings
/// verified on PostgreSQL only. It rejects HANA input, naming the target, until verified.
#[test]
fn relatives_of_verified_targets_are_rejected() {
    for sql in [
        "SELECT a FROM t",
        "SELECT a FROM t WHERE s LIKE_REGEXPR 'a' FLAG 'i'",
        "SELECT CAST(s AS INT) FROM t",
    ] {
        let got = hana(sql, TargetDialect::Netezza);
        assert!(
            matches!(&got, Err(TranslateError::Unsupported { construct, target })
                if target == "netezza" && construct.contains("netezza")),
            "{sql}: {got:?}"
        );
    }
    assert!(translate_from(
        "SELECT a FROM t",
        "sql server",
        "netezza",
        &TranslateOptions::default()
    )
    .is_ok());
}

/// Only PostgreSQL, DuckDB and TrexDB have verified HANA mappings; every other target rejects
/// HANA input, even a plain query, naming the target.
#[test]
fn unverified_targets_reject_hana_input() {
    let verified = [
        TargetDialect::PostgreSql,
        TargetDialect::DuckDb,
        TargetDialect::TrexDb,
    ];
    let mut failures = Vec::new();
    for &target in TargetDialect::all() {
        for sql in [
            "SELECT a FROM t",
            r#"SELECT "a" FROM "s"."t" WHERE "b" = 1"#,
            "INSERT INTO t (a) VALUES (1)",
        ] {
            let got = hana(sql, target);
            let rejected = matches!(&got, Err(TranslateError::Unsupported { construct, target: t })
                if construct.contains("HANA input") && t == target.name());
            if rejected == verified.contains(&target) {
                failures.push(format!("{sql} -> {}: {got:?}", target.name()));
            }
        }
        assert!(
            translate_from(
                "SELECT a FROM t",
                "sql server",
                target.name(),
                &TranslateOptions::default()
            )
            .is_ok(),
            "{}",
            target.name()
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// MERGE and UPDATE with a FROM list have no verified mapping: PostgreSQL reads a target
/// table repeated in FROM as a second instance (a self-join), HANA as the target itself.
#[test]
fn merge_and_update_from_are_unsupported() {
    for sql in [
        "MERGE INTO t USING s ON t.a = s.a WHEN MATCHED THEN UPDATE SET b = s.b",
        "UPDATE t SET b = s.b FROM t, s WHERE t.a = s.a",
        "UPDATE t SET b = s.b FROM s WHERE t.a = s.a",
    ] {
        for target in [
            TargetDialect::PostgreSql,
            TargetDialect::DuckDb,
            TargetDialect::TrexDb,
        ] {
            let got = hana(sql, target);
            assert!(
                matches!(&got, Err(TranslateError::Unsupported { .. })),
                "{sql} -> {}: {got:?}",
                target.name()
            );
        }
    }
    assert!(hana("UPDATE t SET b = 1 WHERE a = 2", TargetDialect::PostgreSql).is_ok());
}

/// A plain query with quoted names reads the same from HANA as from SQL Server.
#[test]
fn hana_identity_select() {
    let sql = r#"SELECT "a" FROM "s"."t" WHERE "b" = 1"#;
    let opts = TranslateOptions::default();
    let mut failures = Vec::new();
    for target in hana_targets() {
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
        for target in hana_targets() {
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

/// A binary parameter (D2E binds a Node `Buffer` for a BLOB) is written as is, as a text one is,
/// on every target: a cast would not keep its bytes.
#[test]
fn binary_param_is_not_cast() {
    let sql = r#"INSERT INTO "Config" ("Id", "Data", "Changed") VALUES (?, ?, ?)"#;
    let binary = [ParamType::Text, ParamType::Binary, ParamType::Date];
    let text = [ParamType::Text, ParamType::Text, ParamType::Date];
    for target in hana_targets() {
        for opts in [TranslateOptions::new(), dollar()] {
            let got = translate_from(
                sql,
                "hana",
                target.name(),
                &opts.clone().with_param_types(binary),
            );
            let want = translate_from(sql, "hana", target.name(), &opts.with_param_types(text));
            assert_eq!(got, want, "{}", target.name());
        }
    }
    expect(
        sql,
        &dollar().with_param_types(binary),
        &VERIFIED.map(|target| {
            (
                target,
                r#"INSERT INTO "Config" ("Id", "Data", "Changed") VALUES ($1, $2, CAST($3 AS DATE))"#,
            )
        }),
    );
    expect(
        "UPDATE t SET b = ? WHERE a = ?",
        &TranslateOptions::new().with_param_types([ParamType::Binary, ParamType::Binary]),
        &five(
            "UPDATE t SET b = ? WHERE a = ?",
            "update t set b = ? where a = ?",
            "UPDATE t SET b = ? WHERE a = ?",
        ),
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

/// The targets HANA predicates and statements are verified on: PostgreSQL and DuckDB (TrexDB
/// translates like DuckDB).
/// HANA's UPPER and LOWER take a number or datetime as its string form; the targets have no
/// UPPER(integer), so a value that is not statically text is cast to VARCHAR first. A parameter
/// stays uncast, so typed binding still applies.
#[test]
fn upper_and_lower_cast_values_that_are_not_text() {
    let want = "SELECT a FROM t WHERE UPPER(CAST(person_id AS VARCHAR)) = UPPER($1) \
                AND LOWER(CAST(d AS VARCHAR)) = LOWER('x') AND UPPER(TRIM(s)) = 'X'";
    expect(
        "SELECT a FROM t WHERE UPPER(person_id) = UPPER(?) AND LOWER(d) = LOWER('x') \
         AND UPPER(TRIM(s)) = 'X'",
        &dollar(),
        &VERIFIED.map(|target| (target, want)),
    );
}

/// A parameter converted to an integer is read as text, so PostgreSQL can type it.
#[test]
fn integer_conversion_of_a_parameter_reads_text() {
    let postgres = r#"SELECT CAST(CASE WHEN CAST($1 AS TEXT) ~ '^ *[+-]?[0-9]+([eE]\+?[0-9]+)? *$' THEN CAST(CAST(CAST($1 AS TEXT) AS NUMERIC) AS TEXT) ELSE 'not a valid number string: ' || CAST($1 AS TEXT) END AS INT), CAST(CASE WHEN CAST($2 AS TEXT) ~ '^ *[+-]?[0-9]+([eE]\+?[0-9]+)? *$' THEN CAST(CAST(CAST($2 AS TEXT) AS NUMERIC) AS TEXT) ELSE 'not a valid number string: ' || CAST($2 AS TEXT) END AS INT) FROM t"#;
    let duckdb = r#"SELECT CAST(CASE WHEN REGEXP_FULL_MATCH(CAST($1 AS VARCHAR), ' *[+-]?[0-9]+([eE]\+?[0-9]+)? *') THEN CAST(CAST(CAST($1 AS VARCHAR) AS DECIMAL(38, 0)) AS VARCHAR) ELSE 'not a valid number string: ' || CAST($1 AS VARCHAR) END AS INT), CAST(CASE WHEN REGEXP_FULL_MATCH(CAST($2 AS VARCHAR), ' *[+-]?[0-9]+([eE]\+?[0-9]+)? *') THEN CAST(CAST(CAST($2 AS VARCHAR) AS DECIMAL(38, 0)) AS VARCHAR) ELSE 'not a valid number string: ' || CAST($2 AS VARCHAR) END AS INT) FROM t"#;
    expect(
        "SELECT CAST(? AS INT), TO_INTEGER(?) FROM t",
        &dollar(),
        &[
            (TargetDialect::PostgreSql, postgres),
            (TargetDialect::DuckDb, duckdb),
            (TargetDialect::TrexDb, duckdb),
        ],
    );
}

/// Mappings that write an argument more than once reject a sequence or random value there.
#[test]
fn repeated_volatile_arguments_are_unsupported() {
    for sql in [
        "SELECT TO_INTEGER(seq.NEXTVAL) FROM DUMMY",
        "SELECT CAST(seq.NEXTVAL AS INT) FROM DUMMY",
        "SELECT ROUND(TO_DOUBLE(seq.NEXTVAL), 2) FROM DUMMY",
        "SELECT MONTHS_BETWEEN(d, ADD_DAYS(d, seq.NEXTVAL)) FROM t",
        "SELECT TO_BIGINT(TO_VARCHAR(RAND())) FROM DUMMY",
        "SELECT UPPER(TO_TIMESTAMP(s)) FROM t",
    ] {
        for target in VERIFIED {
            let got = hana(sql, target);
            assert!(
                matches!(got, Err(TranslateError::Unsupported { .. })),
                "{sql} -> {}: {got:?}",
                target.name()
            );
        }
    }
}

const VERIFIED: [TargetDialect; 3] = [
    TargetDialect::PostgreSql,
    TargetDialect::DuckDb,
    TargetDialect::TrexDb,
];

/// Targets without a verified mapping for them.
const UNVERIFIED: [TargetDialect; 13] = [
    TargetDialect::SqlServer,
    TargetDialect::Pdw,
    TargetDialect::Synapse,
    TargetDialect::Oracle,
    TargetDialect::Redshift,
    TargetDialect::BigQuery,
    TargetDialect::Snowflake,
    TargetDialect::Spark,
    TargetDialect::Hive,
    TargetDialect::Impala,
    TargetDialect::Sqlite,
    TargetDialect::Iris,
    TargetDialect::Netezza,
];

/// HANA input, then the PostgreSQL and the DuckDB output.
const PREDICATES: &[(&str, &str, &str)] = &[
    (
        "SELECT a FROM t WHERE s LIKE_REGEXPR 'a.c' FLAG 'i'",
        r"SELECT a FROM t WHERE (CAST(s AS VARCHAR) ~* 'a[^\n]c')",
        "SELECT a FROM t WHERE (REGEXP_MATCHES(CAST(s AS VARCHAR), 'a.c', 'i'))",
    ),
    (
        "SELECT a FROM t WHERE s NOT LIKE_REGEXPR 'a' AND b = 1",
        "SELECT a FROM t WHERE (NOT CAST(s AS VARCHAR) ~ 'a') AND b = 1",
        "SELECT a FROM t WHERE (NOT REGEXP_MATCHES(CAST(s AS VARCHAR), 'a')) AND b = 1",
    ),
    (
        "SELECT SNIPPETS(s) FROM t WHERE CONTAINS(s, '50%_off', FUZZY(0.5))",
        "SELECT s FROM t WHERE (STRPOS(LOWER(CAST(s AS VARCHAR)), LOWER('50%_off')) > 0)",
        "SELECT s FROM t WHERE (STRPOS(LOWER(CAST(s AS VARCHAR)), LOWER('50%_off')) > 0)",
    ),
    (
        "SELECT seq.NEXTVAL, s.\"Seq\".CURRVAL FROM DUMMY",
        "SELECT NEXTVAL('seq'), CURRVAL('s.\"Seq\"') FROM (SELECT 'X' AS DUMMY) AS DUMMY",
        "SELECT NEXTVAL('seq'), CURRVAL('s.\"Seq\"') FROM (SELECT 'X' AS DUMMY) AS DUMMY",
    ),
    (
        "CREATE LOCAL TEMPORARY COLUMN TABLE \"#t\" (a INT)",
        "CREATE TEMPORARY TABLE \"#t\" (a INT)",
        "CREATE TEMPORARY TABLE \"#t\" (a INT)",
    ),
    (
        "CREATE LOCAL TEMPORARY TABLE #t (a INT)",
        "CREATE TEMPORARY TABLE \"#T\" (a INT)",
        "CREATE TEMPORARY TABLE \"#T\" (a INT)",
    ),
    (
        "SELECT \"pid\" FROM PatientRequest0 WITH HINT(NO_INLINE)",
        "SELECT \"pid\" FROM PatientRequest0",
        "SELECT \"pid\" FROM PatientRequest0",
    ),
];

#[test]
fn predicates_and_statements_on_verified_targets() {
    let mut failures = Vec::new();
    for (sql, postgres, duckdb) in PREDICATES {
        for target in VERIFIED {
            let want = if target == TargetDialect::PostgreSql {
                postgres
            } else {
                duckdb
            };
            let got = hana(sql, target);
            if got.as_deref() != Ok(*want) {
                failures.push(format!(
                    "{sql} -> {}:\n  want {want:?}\n  got  {got:?}",
                    target.name()
                ));
            }
        }
        if sql.contains("HINT") {
            continue;
        }
        for target in UNVERIFIED {
            let got = hana(sql, target);
            if !matches!(got, Err(TranslateError::Unsupported { .. })) {
                failures.push(format!(
                    "{sql} -> {}: expected Unsupported, got {got:?}",
                    target.name()
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A hint only steers HANA's optimizer: it is dropped on every target.
#[test]
fn hints_are_dropped() {
    for target in hana_targets() {
        let out = hana("SELECT a FROM t WITH HINT (NO_INLINE)", target)
            .unwrap_or_else(|e| panic!("{}: {e}", target.name()));
        assert!(!out.to_ascii_uppercase().contains("HINT"), "{out}");
    }
}

/// Anything the mapping cannot show to give HANA's result stays an error naming it.
#[test]
fn unverified_predicates_are_unsupported() {
    let mut failures = Vec::new();
    for sql in [
        "SELECT a FROM t WHERE s LIKE_REGEXPR ?",
        "SELECT a FROM t WHERE s LIKE_REGEXPR 'a' FLAG 'm'",
        r"SELECT a FROM t WHERE s LIKE_REGEXPR '\bword'",
        "SELECT a FROM t WHERE s LIKE_REGEXPR '(?i)a'",
        "SELECT a FROM t WHERE s LIKE_REGEXPR 'a{1000}'",
        "SELECT a FROM t WHERE CONTAINS(s, 'x')",
        "SELECT a FROM t WHERE CONTAINS(s, '', FUZZY(0.5))",
        "SELECT SCORE() FROM t WHERE CONTAINS(s, 'x', FUZZY(0.5))",
        "SELECT t.NEXTVAL FROM t",
        "CREATE GLOBAL TEMPORARY TABLE t (a INT)",
        "SELECT MEDIAN(x) FROM t",
        "SELECT a FROM t WHERE s LIKE_REGEXPR 'a$*'",
    ] {
        for target in VERIFIED.into_iter().chain(UNVERIFIED) {
            let got = hana(sql, target);
            if !matches!(got, Err(TranslateError::Unsupported { .. })) {
                failures.push(format!(
                    "{sql} -> {}: expected Unsupported, got {got:?}",
                    target.name()
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

const UPSERT: &str = r#"UPSERT "ConfigDbModels_UserDefaultConfig" ("User", "ConfigType", "ConfigId", "ConfigVersion") VALUES (?,?,?,?) WITH PRIMARY KEY"#;

/// D2E's UPSERT, with the key D2E's own translation uses.
#[test]
fn upsert_with_primary_key_is_insert_on_conflict() {
    let keys = |opts: TranslateOptions| {
        opts.with_upsert_key("ConfigDbModels_UserDefaultConfig", ["User", "ConfigType"])
    };
    let want = r#"INSERT INTO "ConfigDbModels_UserDefaultConfig" ("User", "ConfigType", "ConfigId", "ConfigVersion") VALUES ($1, $2, $3, $4) ON CONFLICT("User", "ConfigType") DO UPDATE SET "ConfigId" = EXCLUDED."ConfigId", "ConfigVersion" = EXCLUDED."ConfigVersion""#;
    expect(
        UPSERT,
        &keys(dollar()),
        &VERIFIED.map(|target| (target, want)),
    );
    let question =
        translate_from(UPSERT, "hana", "postgresql", &keys(TranslateOptions::new())).unwrap();
    assert!(
        question.contains("VALUES (?, ?, ?, ?) ON CONFLICT"),
        "{question}"
    );
    let sqlite = translate_from(UPSERT, "hana", "sqlite", &keys(TranslateOptions::new())).unwrap();
    assert!(sqlite.contains("ON CONFLICT"), "{sqlite}");
    for target in UNVERIFIED {
        if matches!(target, TargetDialect::Sqlite | TargetDialect::Netezza) {
            continue;
        }
        let got = translate_from(UPSERT, "hana", target.name(), &keys(dollar()));
        assert!(
            matches!(&got, Err(TranslateError::Unsupported { construct, .. }) if construct.contains("UPSERT")),
            "{}: {got:?}",
            target.name()
        );
    }
}

/// Without its key columns an UPSERT has no translation.
#[test]
fn upsert_without_key_columns_is_unsupported() {
    let other_table = dollar().with_upsert_key("Other", ["User"]);
    let missing_column = dollar().with_upsert_key("ConfigDbModels_UserDefaultConfig", ["Id"]);
    for opts in [dollar(), other_table, missing_column] {
        for target in hana_targets() {
            let got = translate_from(UPSERT, "hana", target.name(), &opts);
            assert!(
                matches!(&got, Err(TranslateError::Unsupported { construct, .. }) if construct.contains("UPSERT")),
                "{}: {got:?}",
                target.name()
            );
        }
    }
}

/// A quoted function name keeps its quotes, so PostgreSQL and DuckDB find the function HANA
/// does (D2E's `"ConfigDbProcedures_DeleteConfiguration"(?,?,?)` in FROM, read by PostgreSQL in
/// lower case without them).
#[test]
fn quoted_function_names_keep_their_quotes() {
    let opts = dollar().with_schema_placeholder("SCHEMA", "cdm");
    for (sql, want) in [
        (
            r#"select count(*) from "ConfigDbProcedures_DeleteConfiguration"(?,?,?)"#,
            r#"SELECT count(*) FROM "ConfigDbProcedures_DeleteConfiguration"($1, $2, $3)"#,
        ),
        (
            r#"SELECT d.n FROM "Config_Delete"(?) AS d"#,
            r#"SELECT d.n FROM "Config_Delete"($1) AS d"#,
        ),
        (
            r#"SELECT * FROM "S"."Config_Delete"(?)"#,
            r#"SELECT * FROM "S"."Config_Delete"($1)"#,
        ),
        (
            r#"SELECT * FROM s."Config_Delete"(?)"#,
            r#"SELECT * FROM s."Config_Delete"($1)"#,
        ),
        (
            r#"SELECT * FROM $$SCHEMA$$."Config_Delete"(?)"#,
            r#"SELECT * FROM "cdm"."Config_Delete"($1)"#,
        ),
        (
            r#"SELECT * FROM $$OTHER$$."Config_Delete"(?)"#,
            r#"SELECT * FROM $$OTHER$$."Config_Delete"($1)"#,
        ),
        (
            r#"SELECT "My_Func"(a, ?) FROM t"#,
            r#"SELECT "My_Func"(a, $1) FROM t"#,
        ),
        (
            r#"SELECT "S"."My_Func"(a) FROM t WHERE s."My_Func"(a) = ?"#,
            r#"SELECT "S"."My_Func"(a) FROM t WHERE s."My_Func"(a) = $1"#,
        ),
        (
            r#"SELECT $$SCHEMA$$."My_Func"(a) FROM t"#,
            r#"SELECT "cdm"."My_Func"(a) FROM t"#,
        ),
    ] {
        expect(sql, &opts, &VERIFIED.map(|target| (target, want)));
    }
    // An unquoted name is upper case on HANA only; a quoted spelling of a HANA built-in in
    // another case may name that built-in on DuckDB.
    for sql in [
        "SELECT * FROM s.Config_Delete(?)",
        "SELECT s.My_Func(a) FROM t",
        r#"SELECT "Upper"(a) FROM t"#,
    ] {
        for target in VERIFIED {
            let got = translate_from(sql, "hana", target.name(), &opts);
            assert!(
                matches!(&got, Err(TranslateError::Unsupported { .. })),
                "{sql} ({}): {got:?}",
                target.name()
            );
        }
    }
    // Other targets keep rejecting calls of HANA user functions.
    for sql in [
        r#"SELECT "My_Func"(a) FROM t"#,
        r#"SELECT * FROM "S"."Config_Delete"(?)"#,
    ] {
        for target in UNVERIFIED {
            let got = translate_from(sql, "hana", target.name(), &opts);
            assert!(
                matches!(&got, Err(TranslateError::Unsupported { .. })),
                "{sql} ({}): {got:?}",
                target.name()
            );
        }
    }
}

/// The same holds for SQL Server input: the quotes of a table function's name are kept.
#[test]
fn quoted_table_function_names_keep_their_quotes_from_sql_server() {
    for (sql, want) in [
        (
            "SELECT COUNT(*) FROM [Config_Delete](1, 'a')",
            r#"FROM "Config_Delete"(1, 'a')"#,
        ),
        (
            "SELECT * FROM [S].[Config_Delete](1)",
            r#"FROM "S"."Config_Delete"(1)"#,
        ),
    ] {
        for target in [TargetDialect::PostgreSql, TargetDialect::DuckDb] {
            let got = translate_from(sql, "sql server", target.name(), &TranslateOptions::new())
                .unwrap_or_else(|e| panic!("{sql} ({}): {e}", target.name()));
            assert!(got.contains(want), "{sql} ({}): {got}", target.name());
        }
    }
}
