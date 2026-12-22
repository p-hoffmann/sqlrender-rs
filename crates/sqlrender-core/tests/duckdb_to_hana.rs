//! DuckDB → HANA pushdown: statement kinds, names resolved through the HANA catalog, and
//! positional output columns.

use sqlrender_core::{
    translate_duckdb_to_hana, translate_duckdb_to_hana_with_params, DuckDbParamType, HanaCatalog,
    HanaColumn, HanaTable, ParamRule, ParamValue, PushdownSql, TranslateError,
};

/// Schema `CDM` with `PERSON(PERSON_ID, GENDER_CONCEPT_ID, YEAR_OF_BIRTH)`,
/// `OBSERVATION_PERIOD(PERSON_ID, OBSERVATION_PERIOD_ID, OBSERVATION_PERIOD_START_DATE)`,
/// `CONCEPT(CONCEPT_ID, CONCEPT_CODE, IS_STANDARD)` and `MEASUREMENT` (a column of each other
/// HANA type), found ignoring case.
struct Catalog;

impl HanaCatalog for Catalog {
    fn schema(&self, name: &str) -> Option<String> {
        name.eq_ignore_ascii_case("cdm").then(|| "CDM".to_string())
    }

    fn table(&self, schema: &str, name: &str) -> Option<HanaTable> {
        if schema != "CDM" {
            return None;
        }
        let columns: &[(&str, &str)] = if name.eq_ignore_ascii_case("person") {
            &[
                ("PERSON_ID", "BIGINT"),
                ("GENDER_CONCEPT_ID", "INTEGER"),
                ("YEAR_OF_BIRTH", "INTEGER"),
            ]
        } else if name.eq_ignore_ascii_case("observation_period") {
            &[
                ("PERSON_ID", "BIGINT"),
                ("OBSERVATION_PERIOD_ID", "BIGINT"),
                ("OBSERVATION_PERIOD_START_DATE", "DATE"),
            ]
        } else if name.eq_ignore_ascii_case("concept") {
            &[
                ("CONCEPT_ID", "INTEGER"),
                ("CONCEPT_CODE", "NVARCHAR"),
                ("IS_STANDARD", "BOOLEAN"),
            ]
        } else if name.eq_ignore_ascii_case("measurement") {
            &[
                ("MEASUREMENT_ID", "BIGINT"),
                ("VALUE_AS_NUMBER", "DOUBLE"),
                ("RANGE_LOW", "DECIMAL"),
                ("QUANTITY", "REAL"),
                ("UNIT_SOURCE_VALUE", "VARCHAR"),
                ("MEASUREMENT_DATE", "DATE"),
                ("MEASUREMENT_TIME", "TIME"),
                ("MEASUREMENT_DATETIME", "TIMESTAMP"),
                ("VALUE_SOURCE_VALUE", "CHAR"),
                ("OPERATOR_CONCEPT_ID", "SMALLINT"),
            ]
        } else {
            return None;
        };
        Some(HanaTable {
            name: name.to_ascii_uppercase(),
            columns: columns
                .iter()
                .map(|(name, data_type)| HanaColumn {
                    name: name.to_string(),
                    data_type: data_type.to_string(),
                })
                .collect(),
        })
    }
}

fn tr(sql: &str) -> Result<PushdownSql, TranslateError> {
    translate_duckdb_to_hana(sql, "h", None, &Catalog)
}

fn ok(sql: &str) -> PushdownSql {
    tr(sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"))
}

fn pushdown(sql: &str, columns: usize) -> PushdownSql {
    PushdownSql {
        sql: sql.to_string(),
        columns,
        binds: Vec::new(),
        params: Vec::new(),
    }
}

fn assert_unsupported(result: Result<PushdownSql, TranslateError>, sql: &str) {
    assert!(
        matches!(result, Err(TranslateError::Unsupported { .. })),
        "{sql}: {result:?}"
    );
}

fn unsupported(sql: &str) {
    assert_unsupported(tr(sql), sql);
}

const PERSON_ID: &str = r#"SELECT "PERSON"."PERSON_ID" AS "c1" FROM "CDM"."PERSON""#;

#[test]
fn simple_select_is_qualified_and_aliased() {
    assert_eq!(
        ok("select person_id from h.cdm.person"),
        pushdown(PERSON_ID, 1)
    );
}

#[test]
fn star_expands_from_catalog() {
    assert_eq!(
        ok("select * from h.cdm.person"),
        pushdown(
            r#"SELECT "PERSON"."PERSON_ID" AS "c1", "PERSON"."GENDER_CONCEPT_ID" AS "c2", "PERSON"."YEAR_OF_BIRTH" AS "c3" FROM "CDM"."PERSON""#,
            3
        )
    );
    assert_eq!(
        ok("select p.*, p.person_id from h.cdm.person p"),
        pushdown(
            r#"SELECT "p"."PERSON_ID" AS "c1", "p"."GENDER_CONCEPT_ID" AS "c2", "p"."YEAR_OF_BIRTH" AS "c3", "p"."PERSON_ID" AS "c4" FROM "CDM"."PERSON" AS "p""#,
            4
        )
    );
}

#[test]
fn identifiers_resolve_to_catalog_spelling() {
    assert_eq!(
        ok("select Person_Id from h.CDM.Person"),
        pushdown(PERSON_ID, 1)
    );
    assert_eq!(
        ok(r#"select "PERSON_id" from "H"."cdm"."person""#),
        pushdown(PERSON_ID, 1)
    );
    assert_eq!(
        ok("select person.person_id from h.cdm.person"),
        pushdown(PERSON_ID, 1)
    );
}

#[test]
fn default_schema_resolves_short_names() {
    for sql in [
        "select person_id from person",
        "select person_id from cdm.person",
    ] {
        assert_eq!(
            translate_duckdb_to_hana(sql, "h", Some("cdm"), &Catalog).unwrap(),
            pushdown(PERSON_ID, 1),
            "{sql}"
        );
    }
}

#[test]
fn table_aliases_qualify_columns() {
    assert_eq!(
        ok("select P.year_of_birth as yob from h.cdm.person p"),
        pushdown(
            r#"SELECT "p"."YEAR_OF_BIRTH" AS "c1" FROM "CDM"."PERSON" AS "p""#,
            1
        )
    );
}

#[test]
fn where_group_by_and_order_by() {
    assert_eq!(
        ok("select gender_concept_id from h.cdm.person \
            where year_of_birth > 1950 and (person_id <> 3 or not person_id is null) \
            and gender_concept_id is not null group by gender_concept_id \
            order by gender_concept_id desc"),
        pushdown(
            r#"SELECT "PERSON"."GENDER_CONCEPT_ID" AS "c1" FROM "CDM"."PERSON" WHERE "PERSON"."YEAR_OF_BIRTH" > 1950 AND ("PERSON"."PERSON_ID" <> 3 OR NOT "PERSON"."PERSON_ID" IS NULL) AND "PERSON"."GENDER_CONCEPT_ID" IS NOT NULL GROUP BY "PERSON"."GENDER_CONCEPT_ID" ORDER BY "PERSON"."GENDER_CONCEPT_ID" DESC NULLS LAST"#,
            1
        )
    );
    // DuckDB sorts NULLs last in both directions; HANA's default puts them first ascending.
    assert_eq!(
        ok("select person_id from h.cdm.person order by year_of_birth, person_id nulls first").sql,
        r#"SELECT "PERSON"."PERSON_ID" AS "c1" FROM "CDM"."PERSON" ORDER BY "PERSON"."YEAR_OF_BIRTH" NULLS LAST, "PERSON"."PERSON_ID" NULLS FIRST"#
    );
}

#[test]
fn joins_and_ctes() {
    assert_eq!(
        ok(
            "select p.person_id, op.observation_period_id from h.cdm.person p \
            join h.cdm.observation_period op on p.person_id = op.person_id"
        ),
        pushdown(
            r#"SELECT "p"."PERSON_ID" AS "c1", "op"."OBSERVATION_PERIOD_ID" AS "c2" FROM "CDM"."PERSON" AS "p" INNER JOIN "CDM"."OBSERVATION_PERIOD" AS "op" ON "p"."PERSON_ID" = "op"."PERSON_ID""#,
            2
        )
    );
    assert_eq!(
        ok(
            "with c as (select person_id as id, year_of_birth from h.cdm.person) \
            select * from c where id = 1"
        ),
        pushdown(
            r#"WITH "c" AS (SELECT "PERSON"."PERSON_ID" AS "id", "PERSON"."YEAR_OF_BIRTH" AS "year_of_birth" FROM "CDM"."PERSON") SELECT "c"."id" AS "c1", "c"."year_of_birth" AS "c2" FROM "c" WHERE "c"."id" = 1"#,
            2
        )
    );
}

#[test]
fn unresolved_or_ambiguous_columns_are_unsupported() {
    unsupported("select no_such_column from h.cdm.person");
    // In both tables.
    unsupported("select person_id from h.cdm.person, h.cdm.observation_period");
    unsupported("select person_id as p from h.cdm.person where p = 1");
}

#[test]
fn unknown_table_is_unsupported() {
    unsupported("select * from h.cdm.no_such_table");
    unsupported("select * from h.no_such_schema.person");
}

#[test]
fn other_catalog_is_unsupported() {
    unsupported("select 1 from h.cdm.person, local_t");
    unsupported("select * from other.cdm.person");
    // Without a default schema, a short name is DuckDB's own.
    unsupported("select * from cdm.person");
    unsupported("select * from person");
}

#[test]
fn temp_table_is_unsupported() {
    unsupported("select * from temp.main.t");
    unsupported("select * from temp.t");
    assert_unsupported(
        translate_duckdb_to_hana("select * from temp.main.person", "h", Some("cdm"), &Catalog),
        "temp.main.person",
    );
}

#[test]
fn writes_are_unsupported() {
    for sql in [
        "insert into h.cdm.person values (1, 2, 3)",
        "update h.cdm.person set year_of_birth = 1",
        "delete from h.cdm.person",
        "create table t (a int)",
        "pragma version",
        "set threads = 4",
    ] {
        unsupported(sql);
    }
}

#[test]
fn parameters_without_types_are_unsupported() {
    unsupported("select person_id from h.cdm.person where person_id = ?");
    unsupported("select person_id from h.cdm.person where person_id = $1");
}

fn with_params(sql: &str, params: &[DuckDbParamType]) -> Result<PushdownSql, TranslateError> {
    translate_duckdb_to_hana_with_params(sql, "h", None, &Catalog, params)
}

fn ok_params(sql: &str, params: &[DuckDbParamType]) -> PushdownSql {
    with_params(sql, params).unwrap_or_else(|e| panic!("{sql}: {e:?}"))
}

fn rule(param_type: DuckDbParamType, used: bool, ascii: bool) -> ParamRule {
    ParamRule {
        param_type,
        used,
        ascii,
    }
}

/// `$n` of text and integer types: a typed `?`, bound by position (see "Parameters").
#[test]
fn parameters() {
    use DuckDbParamType as T;
    let push = ok_params(
        "select person_id from h.cdm.person where person_id = $2 and year_of_birth in ($1, $2)",
        &[T::Integer, T::BigInt],
    );
    assert_eq!(
        push.sql,
        r#"SELECT "PERSON"."PERSON_ID" AS "c1" FROM "CDM"."PERSON" WHERE "PERSON"."PERSON_ID" = CAST(? AS BIGINT) AND "PERSON"."YEAR_OF_BIRTH" IN (CAST(? AS INTEGER), CAST(? AS BIGINT))"#
    );
    assert_eq!(push.binds, [1, 0, 1]);
    assert_eq!(
        push.params,
        [rule(T::Integer, true, false), rule(T::BigInt, true, false)]
    );
    assert_eq!(push.columns, 1);

    // The order of the `?` in the HANA text, whatever the numbers.
    let push = ok_params(
        "select $2 as v, concept_id from h.cdm.concept where concept_code = $1",
        &[T::Varchar, T::SmallInt],
    );
    assert_eq!(
        push.sql,
        r#"SELECT CAST(? AS INTEGER) AS "c1", "CONCEPT"."CONCEPT_ID" AS "c2" FROM "CDM"."CONCEPT" WHERE "CONCEPT"."CONCEPT_CODE" = CAST(? AS NVARCHAR(5000))"#
    );
    assert_eq!(push.binds, [1, 0]);

    // Copied by the translation: avg's argument, the item an ORDER BY alias names.
    let push = ok_params("select avg($1) from h.cdm.person", &[T::Integer]);
    assert_eq!(
        push.sql,
        r#"SELECT (CAST(SUM(CAST(? AS INTEGER)) AS DOUBLE) / CAST(COUNT(CAST(? AS INTEGER)) AS DOUBLE)) AS "c1" FROM "CDM"."PERSON""#
    );
    assert_eq!(push.binds, [0, 0]);
    let push = ok_params(
        "select person_id + $1 as x from h.cdm.person order by x",
        &[T::BigInt],
    );
    assert_eq!(
        push.sql,
        r#"SELECT "PERSON"."PERSON_ID" + CAST(? AS BIGINT) AS "c1" FROM "CDM"."PERSON" ORDER BY "PERSON"."PERSON_ID" + CAST(? AS BIGINT) NULLS LAST"#
    );
    assert_eq!(push.binds, [0, 0]);

    // In CASE, coalesce, HAVING, an ON, a subquery, and as a select item; NULL tests.
    let cases: &[(&str, &[T])] = &[
        (
            "select case when concept_code = $1 then $2 else 0 end from h.cdm.concept",
            &[T::Varchar, T::Integer],
        ),
        (
            "select coalesce(concept_code, $1) as c from h.cdm.concept",
            &[T::Varchar],
        ),
        (
            "select gender_concept_id, count(*) from h.cdm.person group by gender_concept_id \
             having count(*) > $1",
            &[T::BigInt],
        ),
        (
            "select p.person_id from h.cdm.person p join h.cdm.concept c \
             on c.concept_id = p.gender_concept_id and c.concept_code = $1",
            &[T::Varchar],
        ),
        (
            "select person_id from h.cdm.person where gender_concept_id in \
             (select concept_id from h.cdm.concept where concept_code = $1)",
            &[T::Varchar],
        ),
        (
            "select person_id from h.cdm.person where $1 is null or person_id = $1",
            &[T::BigInt],
        ),
        (
            "select person_id from h.cdm.person where cast($1 as varchar) = '1'",
            &[T::TinyInt],
        ),
        (
            "select concept_id from h.cdm.concept where trim($1) = concept_code",
            &[T::Varchar],
        ),
    ];
    for &(sql, params) in cases {
        ok_params(sql, params);
    }

    // A parameter the statement does not use.
    let push = ok_params("select person_id from h.cdm.person", &[T::Other]);
    assert!(push.binds.is_empty());
    assert_eq!(push.params, [rule(T::Other, false, false)]);
    assert!(push.admits(&[ParamValue::Text("x")]));

    let cases: &[(&str, &[T])] = &[
        // `?`, no type, another type.
        (
            "select person_id from h.cdm.person where person_id = ?",
            &[T::BigInt],
        ),
        (
            "select person_id from h.cdm.person where person_id = $2",
            &[T::BigInt],
        ),
        (
            "select person_id from h.cdm.person where person_id = $1",
            &[T::Other],
        ),
        (
            "select person_id from h.cdm.person where person_id = $1",
            &[],
        ),
        // Classes: text against an integer, text order, a LIKE pattern.
        (
            "select person_id from h.cdm.person where person_id = $1",
            &[T::Varchar],
        ),
        (
            "select concept_id from h.cdm.concept where concept_code < $1",
            &[T::Varchar],
        ),
        (
            "select concept_id from h.cdm.concept where concept_code like $1",
            &[T::Varchar],
        ),
        (
            "select concept_id from h.cdm.concept where regexp_matches(concept_code, $1)",
            &[T::Varchar],
        ),
        (
            "select measurement_id from h.cdm.measurement where value_as_number = $1",
            &[T::BigInt],
        ),
        // LIMIT, OFFSET, GROUP BY and ORDER BY items.
        (
            "select person_id from h.cdm.person order by person_id limit $1",
            &[T::BigInt],
        ),
        (
            "select person_id from h.cdm.person order by person_id limit 1 offset $1",
            &[T::BigInt],
        ),
        (
            "select count(*) from h.cdm.person group by $1",
            &[T::Integer],
        ),
        (
            "select person_id from h.cdm.person order by $1",
            &[T::Integer],
        ),
        (
            "select person_id, row_number() over (order by $1) from h.cdm.person",
            &[T::Integer],
        ),
        // Unary minus of text.
        ("select -$1 from h.cdm.person", &[T::Varchar]),
    ];
    for &(sql, params) in cases {
        assert_unsupported(with_params(sql, params), sql);
    }
}

/// `upper($n)` against `upper` of other text needs an ASCII value; a bare `$n` against
/// `upper(s)` is unsupported (see "Case mapping").
#[test]
fn parameters_under_upper() {
    use DuckDbParamType as T;
    let push = ok_params(
        "select concept_id from h.cdm.concept where upper(concept_code) = upper($1)",
        &[T::Varchar],
    );
    assert_eq!(
        push.sql,
        r#"SELECT "CONCEPT"."CONCEPT_ID" AS "c1" FROM "CDM"."CONCEPT" WHERE UPPER("CONCEPT"."CONCEPT_CODE") = UPPER(CAST(? AS NVARCHAR(5000)))"#
    );
    assert_eq!(push.params, [rule(T::Varchar, true, true)]);
    assert!(push.admits(&[ParamValue::Text("diab")]));
    assert!(push.admits(&[ParamValue::Text("")]));
    assert!(push.admits(&[ParamValue::Null]));
    for v in ["ı", "İ", "straße", "ǅ", "a😀b"] {
        assert!(!push.admits(&[ParamValue::Text(v)]), "{v}");
    }

    // The corpus shape, and in an IN list, reversed, in parentheses.
    for sql in [
        "select person_id from h.cdm.person where upper(cast(person_id as varchar)) = upper($1)",
        "select concept_id from h.cdm.concept where upper(concept_code) in ('A', upper($1))",
        "select concept_id from h.cdm.concept where upper(concept_code) not in (upper($1))",
        "select concept_id from h.cdm.concept where (upper($1)) = upper(concept_code)",
        "select case when upper(concept_code) = upper($1) then 1 else 0 end from h.cdm.concept",
    ] {
        let push = ok_params(sql, &[T::Varchar]);
        assert_eq!(push.params, [rule(T::Varchar, true, true)], "{sql}");
        assert!(!push.admits(&[ParamValue::Text("ß")]), "{sql}");
    }
    // Both sides parameters: both ASCII.
    let push = ok_params(
        "select concept_id from h.cdm.concept where upper($1) = upper($2)",
        &[T::Varchar, T::Varchar],
    );
    assert_eq!(
        push.params,
        [rule(T::Varchar, true, true), rule(T::Varchar, true, true)]
    );
    // Every parameter under upper is ASCII-only, against a constant too, and anywhere in
    // upper's argument.
    for sql in [
        "select concept_id from h.cdm.concept where upper($1) = 'ABC' or upper($1) in ('X')",
        "select concept_id from h.cdm.concept where 'FI' = upper($1)",
        "select concept_id from h.cdm.concept where upper(trim($1)) = 'S'",
    ] {
        let push = ok_params(sql, &[T::Varchar]);
        assert_eq!(push.params, [rule(T::Varchar, true, true)], "{sql}");
        assert!(push.admits(&[ParamValue::Text("abc")]), "{sql}");
        assert!(push.admits(&[ParamValue::Null]), "{sql}");
        for v in ["ß", "ẞ", "ﬁ", "ſ", "İ", "ı", "\u{212A}", "ａ"] {
            assert!(!push.admits(&[ParamValue::Text(v)]), "{sql}: {v}");
        }
    }
    // With any upper in the statement, every text parameter is ASCII-only, wherever it is: in
    // an expression under upper, beside it, or reaching it through a derived table or a WITH
    // column. An integer parameter takes any value of its type.
    for sql in [
        "select concept_id from h.cdm.concept where upper(coalesce($1, concept_code)) = 'A'",
        "select concept_id from h.cdm.concept \
         where upper(case when concept_id > 1 then $1 else concept_code end) = 'A'",
        "select concept_id from h.cdm.concept where concept_code = $1 and upper(concept_code) = 'A'",
        "select d.p from (select $1 as p from h.cdm.concept) as d where upper(d.p) = 'FI'",
        "select d.c from (select coalesce(concept_code, $1) as c from h.cdm.concept) as d \
         where upper(d.c) = 'S'",
        "with w as (select coalesce(concept_code, $1) as c from h.cdm.concept) \
         select w.c from w where upper(w.c) = 'S'",
        "select coalesce(concept_code, $1) as c from h.cdm.concept where upper(concept_code) = 'A'",
    ] {
        let push = ok_params(sql, &[T::Varchar, T::Integer]);
        assert_eq!(
            push.params,
            [rule(T::Varchar, true, true), rule(T::Integer, false, false)],
            "{sql}"
        );
        for v in ["ß", "ẞ", "ﬁ", "ſ", "İ", "ı", "\u{212A}", "ａ"] {
            assert!(
                !push.admits(&[ParamValue::Text(v), ParamValue::Null]),
                "{sql}: {v}"
            );
        }
        assert!(push.admits(&[ParamValue::Text("fi"), ParamValue::Null]), "{sql}");
    }
    let push = ok_params(
        "select concept_id from h.cdm.concept where concept_id = $1 and upper(concept_code) = 'A'",
        &[T::Integer],
    );
    assert_eq!(push.params, [rule(T::Integer, true, false)]);

    // upper($n) only against upper of text or an upper-case ASCII constant (Ruling T10-D): not
    // against a column, a bare parameter or a literal with a lower-case letter.
    for sql in [
        "select concept_id from h.cdm.concept where upper($1) = concept_code",
        "select concept_id from h.cdm.concept where concept_code = upper($1)",
        "select concept_id from h.cdm.concept where upper($1) = 'abc'",
        "select concept_id from h.cdm.concept where upper($1) <> $2",
    ] {
        assert_unsupported(with_params(sql, &[T::Varchar, T::Varchar]), sql);
    }

    for sql in [
        "select concept_id from h.cdm.concept where upper(concept_code) = $1",
        "select concept_id from h.cdm.concept where $1 = upper(concept_code)",
        "select concept_id from h.cdm.concept where upper(concept_code) in ($1)",
        "select concept_id from h.cdm.concept where upper(concept_code) = lower($1)",
        "select upper($1) from h.cdm.concept",
    ] {
        assert_unsupported(with_params(sql, &[T::Varchar]), sql);
    }
}

#[test]
fn parameter_values() {
    use DuckDbParamType as T;
    use ParamValue::{Integer as I, Null, Text};
    let push = ok_params(
        "select person_id from h.cdm.person where person_id in ($1, $2, $3, $4)",
        &[T::TinyInt, T::SmallInt, T::Integer, T::BigInt],
    );
    let ok = |values: &[ParamValue]| push.admits(values);
    assert!(!ok(&[I(1), I(1), I(1)]), "one value per parameter");
    assert!(ok(&[
        I(-128),
        I(-32768),
        I(i64::from(i32::MIN)),
        I(i64::MIN)
    ]));
    assert!(ok(&[I(127), I(32767), I(i64::from(i32::MAX)), I(i64::MAX)]));
    assert!(ok(&[Null, Null, Null, Null]));
    assert!(!ok(&[I(128), I(0), I(0), I(0)]));
    assert!(!ok(&[I(0), I(32768), I(0), I(0)]));
    assert!(!ok(&[I(0), I(0), I(i64::from(i32::MAX) + 1), I(0)]));
    assert!(!ok(&[Text("1"), I(0), I(0), I(0)]), "a text for an integer");
    let push = ok_params(
        "select concept_id from h.cdm.concept where concept_code = $1",
        &[T::Varchar],
    );
    assert_eq!(push.params, [rule(T::Varchar, true, false)]);
    let ok = |values: &[ParamValue]| push.admits(values);
    assert!(ok(&[Text("straße")]), "any text where no upper compares it");
    assert!(!ok(&[I(1)]), "an integer for a text");
    let long = "a".repeat(5000);
    assert!(ok(&[Text(&long)]));
    let too_long = "a".repeat(5001);
    assert!(!ok(&[Text(&too_long)]));
    // Past U+FFFF a character is two UTF-16 code units.
    let wide = "😀".repeat(2500);
    assert!(ok(&[Text(&wide)]));
    let too_wide = format!("{wide}a");
    assert!(!ok(&[Text(&too_wide)]));
    assert_eq!(DuckDbParamType::from_duckdb("varchar"), T::Varchar);
    assert_eq!(DuckDbParamType::from_duckdb("BIGINT"), T::BigInt);
    assert_eq!(DuckDbParamType::from_duckdb("HUGEINT"), T::Other);
    assert_eq!(DuckDbParamType::from_duckdb("UINTEGER"), T::Other);
}

#[test]
fn other_clauses_are_unsupported() {
    for sql in [
        "select person_id from h.cdm.person union all select person_id from h.cdm.person",
        "select 1",
        "select person_id = 1 from h.cdm.person",
        "select person_id from h.cdm.person; select person_id from h.cdm.person",
    ] {
        unsupported(sql);
    }
}

#[test]
fn string_column_vs_number_literal_is_unsupported() {
    // DuckDB compares text ('10' < '9'), HANA numbers.
    unsupported("select concept_id from h.cdm.concept where concept_code = 5");
    unsupported("select concept_id from h.cdm.concept where 5 < concept_code");
    unsupported("select concept_id from h.cdm.concept where concept_id = '5'");
    unsupported(
        "select observation_period_id from h.cdm.observation_period \
         where observation_period_start_date = '2020-01-01'",
    );
    assert_eq!(
        ok(
            "select concept_id from h.cdm.concept where concept_code = '5' and concept_id = 5 \
            and concept_code <> null"
        ),
        pushdown(
            r#"SELECT "CONCEPT"."CONCEPT_ID" AS "c1" FROM "CDM"."CONCEPT" WHERE "CONCEPT"."CONCEPT_CODE" = '5' AND "CONCEPT"."CONCEPT_ID" = 5 AND "CONCEPT"."CONCEPT_CODE" <> NULL"#,
            1
        )
    );
}

#[test]
fn string_vs_integer_column_join_is_unsupported() {
    unsupported(
        "select p.person_id from h.cdm.person p \
         join h.cdm.concept c on c.concept_code = p.gender_concept_id",
    );
    unsupported(
        "select p.person_id from h.cdm.person p, h.cdm.concept c \
         where c.concept_code = p.gender_concept_id",
    );
    assert_eq!(
        ok("select p.person_id from h.cdm.person p \
            left join h.cdm.concept c on c.concept_id = p.gender_concept_id")
        .sql,
        r#"SELECT "p"."PERSON_ID" AS "c1" FROM "CDM"."PERSON" AS "p" LEFT JOIN "CDM"."CONCEPT" AS "c" ON "c"."CONCEPT_ID" = "p"."GENDER_CONCEPT_ID""#
    );
}

#[test]
fn conditions_must_be_conditions() {
    unsupported("select person_id from h.cdm.person where person_id");
    unsupported("select person_id from h.cdm.person where person_id and year_of_birth = 1");
    unsupported("select person_id from h.cdm.person where not person_id");
    unsupported("select person_id from h.cdm.person where null");
    // HANA has no BOOLEAN column as a predicate.
    unsupported("select concept_id from h.cdm.concept where is_standard");
    unsupported("select person_id from h.cdm.person where (person_id = 1) = (year_of_birth = 2)");
}

#[test]
fn literal_types_are_bounded() {
    let sql =
        |literal: &str| format!("select person_id from h.cdm.person where person_id = {literal}");
    for literal in ["2147483647", "1234567890.12345678", "0.000000000000000001"] {
        ok(&sql(literal));
    }
    // BIGINT / HUGEINT and DECIMAL wider than 18 digits on DuckDB.
    for literal in ["2147483648", "1234567890.123456789", "1e3"] {
        unsupported(&sql(literal));
    }
}

#[test]
fn bare_literals_in_the_select_list() {
    // An ASCII string literal or an integer literal, typed as DuckDB types it.
    assert_eq!(
        hana("select 1, 'Days supply' as category from h.cdm.person"),
        r#"SELECT CAST(1 AS INTEGER) AS "c1", CAST('Days supply' AS NVARCHAR(5000)) AS "c2" FROM "CDM"."PERSON""#
    );
    ok("with c as (select person_id, 'a' as k from h.cdm.person) select k from c where k = 'a'");
    for sql in [
        "select null from h.cdm.person",
        "select 'ä' as a from h.cdm.person",
        "select person_id, 1.5 from h.cdm.person",
        "select 2147483648 from h.cdm.person",
        "with c as (select person_id, null as n from h.cdm.person) select person_id from c",
    ] {
        unsupported(sql);
    }
}

#[test]
fn join_conditions_see_only_the_tables_to_their_left() {
    // `FROM a, b JOIN c ON …`: DuckDB joins b and c first.
    unsupported(
        "select p.person_id from h.cdm.person p, h.cdm.concept c \
         join h.cdm.observation_period op on op.person_id = p.person_id",
    );
    unsupported(
        "select p.person_id from h.cdm.person p \
         join h.cdm.observation_period op on op.person_id = c.concept_id \
         join h.cdm.concept c on c.concept_id = p.gender_concept_id",
    );
}

#[test]
fn full_joins() {
    let expected = r#"SELECT "p"."PERSON_ID" AS "c1", "op"."OBSERVATION_PERIOD_ID" AS "c2" FROM "CDM"."PERSON" AS "p" FULL OUTER JOIN "CDM"."OBSERVATION_PERIOD" AS "op" ON "p"."PERSON_ID" = "op"."PERSON_ID""#;
    for kind in ["full join", "full outer join", "FULL OUTER JOIN"] {
        assert_eq!(
            ok(&format!(
                "select p.person_id, op.observation_period_id from h.cdm.person p \
                 {kind} h.cdm.observation_period op on p.person_id = op.person_id"
            )),
            pushdown(expected, 2),
            "{kind}"
        );
    }
    // D2E's shape: a WITH query of one row joined on a constant condition, through `*`.
    let p = ok("with t as (select count(*) as n from h.cdm.person) \
                select * from h.cdm.concept c full join t on 1 = 1");
    assert_eq!(p.columns, 4, "{}", p.sql);
    assert!(
        p.sql.contains(r#"FULL OUTER JOIN "t" ON 1 = 1"#),
        "{}",
        p.sql
    );
    // Derived tables, a chain with other joins, conditions on the NULL-extended side.
    for sql in [
        "select a.person_id, op.person_id from (select person_id from h.cdm.person) a \
         full join h.cdm.observation_period op on a.person_id = op.person_id",
        "select p.person_id, c.concept_id from h.cdm.person p \
         full join h.cdm.observation_period op on p.person_id = op.person_id \
         left join h.cdm.concept c on c.concept_id = p.gender_concept_id",
        "select count(*), count(op.person_id) from h.cdm.person p \
         full join h.cdm.observation_period op on p.person_id = op.person_id \
         where p.person_id is null or op.person_id is null",
        "with f as (select p.person_id as id from h.cdm.person p \
         full join h.cdm.observation_period op on p.person_id = op.person_id) \
         select id from f",
    ] {
        assert!(ok(sql).sql.contains("FULL OUTER JOIN"), "{sql}");
    }
    let declines = |sql: &str, construct: &str| match tr(sql) {
        Err(TranslateError::Unsupported { construct: c, .. }) => {
            assert!(c.contains(construct), "{sql}: {c}")
        }
        other => panic!("{sql}: {other:?}"),
    };
    declines(
        "select person_id from h.cdm.person p \
         full join h.cdm.observation_period op using (person_id)",
        "USING",
    );
    declines(
        "select p.person_id from h.cdm.person p \
         full join h.cdm.observation_period op on op.person_id in (select person_id from h.cdm.person)",
        "subquery in a FULL JOIN condition",
    );
    declines(
        "select p.person_id from h.cdm.person p \
         full join h.cdm.observation_period op on exists (select 1 from h.cdm.concept)",
        "subquery in a FULL JOIN condition",
    );
    declines(
        "select person_id from h.cdm.person where person_id in \
         (select p.person_id from h.cdm.person p \
          full join h.cdm.observation_period op on p.person_id = op.person_id)",
        "FULL JOIN in an IN or EXISTS subquery",
    );
    declines(
        "select p.person_id from h.cdm.person p \
         full join h.cdm.concept c on c.concept_code = p.gender_concept_id",
        "comparison of Text and Int",
    );
    for sql in [
        "select p.person_id from h.cdm.person p \
         right join h.cdm.observation_period op on p.person_id = op.person_id",
        // An ON is a condition.
        "select p.person_id from h.cdm.person p \
         full join h.cdm.observation_period op on p.person_id",
    ] {
        unsupported(sql);
    }
}

/// The HANA statement for `sql`.
fn hana(sql: &str) -> String {
    ok(sql).sql
}

#[test]
fn order_by_writes_duckdb_null_order() {
    // DuckDB sorts NULLs last ascending and descending (default_null_order NULLS_LAST).
    assert_eq!(
        hana("select person_id from h.cdm.person order by year_of_birth"),
        r#"SELECT "PERSON"."PERSON_ID" AS "c1" FROM "CDM"."PERSON" ORDER BY "PERSON"."YEAR_OF_BIRTH" NULLS LAST"#
    );
    assert_eq!(
        hana("select person_id from h.cdm.person order by year_of_birth desc"),
        r#"SELECT "PERSON"."PERSON_ID" AS "c1" FROM "CDM"."PERSON" ORDER BY "PERSON"."YEAR_OF_BIRTH" DESC NULLS LAST"#
    );
}

#[test]
fn limit_and_offset() {
    assert_eq!(
        hana("select person_id from h.cdm.person order by person_id limit 10 offset 5"),
        r#"SELECT "PERSON"."PERSON_ID" AS "c1" FROM "CDM"."PERSON" ORDER BY "PERSON"."PERSON_ID" NULLS LAST LIMIT 10 OFFSET 5"#
    );
    assert_eq!(
        hana("select person_id from h.cdm.person limit 0"),
        r#"SELECT "PERSON"."PERSON_ID" AS "c1" FROM "CDM"."PERSON" LIMIT 0"#
    );
    // Ordered by every GROUP BY expression: no two rows are equal in the order.
    assert_eq!(
        hana(
            "select gender_concept_id, count(*) from h.cdm.person group by gender_concept_id \
              order by gender_concept_id limit 2"
        ),
        r#"SELECT "PERSON"."GENDER_CONCEPT_ID" AS "c1", COUNT(*) AS "c2" FROM "CDM"."PERSON" GROUP BY "PERSON"."GENDER_CONCEPT_ID" ORDER BY "PERSON"."GENDER_CONCEPT_ID" NULLS LAST LIMIT 2"#
    );
    // In a WITH query: with a LIMIT the order is written there; the statement keeps it (see
    // `inner_order`).
    assert_eq!(
        hana("with c as (select person_id from h.cdm.person order by person_id desc limit 3) select person_id from c"),
        r#"WITH "c" AS (SELECT "PERSON"."PERSON_ID" AS "person_id" FROM "CDM"."PERSON" ORDER BY "PERSON"."PERSON_ID" DESC NULLS LAST LIMIT 3) SELECT "c"."person_id" AS "c1" FROM "c" ORDER BY "c"."person_id" DESC NULLS LAST"#
    );
    for sql in [
        "select person_id from h.cdm.person offset 5",
        "select person_id from h.cdm.person limit 1 + 1",
        "select person_id from h.cdm.person limit 1",
        // Rows equal in year_of_birth may be cut either way.
        "select person_id from h.cdm.person order by year_of_birth limit 1",
        "select person_id, year_of_birth from h.cdm.person order by person_id limit 1",
        "with c as (select person_id from h.cdm.person limit 1) select person_id from c",
        "select t.person_id from (select person_id, year_of_birth from h.cdm.person order by year_of_birth limit 1) t",
        "with c as (select person_id from h.cdm.person order by 1) select person_id from c",
        // The statement keeps the order of c, which is not on its output columns.
        "with c as (select person_id from h.cdm.person order by year_of_birth) select person_id from c",
    ] {
        unsupported(sql);
    }
}

#[test]
fn aggregates() {
    assert_eq!(
        ok("select count(*), count(distinct gender_concept_id), count(year_of_birth) from h.cdm.person"),
        pushdown(
            r#"SELECT COUNT(*) AS "c1", COUNT(DISTINCT "PERSON"."GENDER_CONCEPT_ID") AS "c2", COUNT("PERSON"."YEAR_OF_BIRTH") AS "c3" FROM "CDM"."PERSON""#,
            3
        )
    );
    // DuckDB sums integers into a HUGEINT and averages 32-bit integers as DOUBLE(sum) /
    // DOUBLE(count).
    assert_eq!(
        hana("select gender_concept_id, sum(person_id), avg(year_of_birth), min(year_of_birth), max(person_id) \
              from h.cdm.person group by gender_concept_id having count(*) > 1"),
        r#"SELECT "PERSON"."GENDER_CONCEPT_ID" AS "c1", CAST(SUM("PERSON"."PERSON_ID") AS BIGINT) AS "c2", (CAST(SUM("PERSON"."YEAR_OF_BIRTH") AS DOUBLE) / CAST(COUNT("PERSON"."YEAR_OF_BIRTH") AS DOUBLE)) AS "c3", MIN("PERSON"."YEAR_OF_BIRTH") AS "c4", MAX("PERSON"."PERSON_ID") AS "c5" FROM "CDM"."PERSON" GROUP BY "PERSON"."GENDER_CONCEPT_ID" HAVING COUNT(*) > 1"#
    );
    assert_eq!(
        hana("select min(value_as_number), max(measurement_date), min(quantity) from h.cdm.measurement"),
        r#"SELECT MIN("MEASUREMENT"."VALUE_AS_NUMBER") AS "c1", MAX("MEASUREMENT"."MEASUREMENT_DATE") AS "c2", MIN("MEASUREMENT"."QUANTITY") AS "c3" FROM "CDM"."MEASUREMENT""#
    );
    for sql in [
        // DuckDB averages BIGINT in long double, and sums floating point in its own order.
        "select avg(person_id) from h.cdm.person",
        "select avg(value_as_number) from h.cdm.measurement",
        "select sum(value_as_number) from h.cdm.measurement",
        "select sum(range_low) from h.cdm.measurement",
        "select sum(distinct year_of_birth) from h.cdm.person",
        "select count(*) filter (where year_of_birth > 1) from h.cdm.person",
        "select count(distinct value_source_value) from h.cdm.measurement",
        "select min(value_source_value) from h.cdm.measurement",
        "select string_agg(concept_code, ',') from h.cdm.concept",
    ] {
        unsupported(sql);
    }
}

#[test]
fn casts() {
    assert_eq!(
        hana("select year_of_birth::INTEGER, CAST(year_of_birth AS VARCHAR), CAST(gender_concept_id AS BIGINT), \
              CAST(year_of_birth AS DOUBLE) from h.cdm.person"),
        r#"SELECT CAST("PERSON"."YEAR_OF_BIRTH" AS INTEGER) AS "c1", CAST("PERSON"."YEAR_OF_BIRTH" AS NVARCHAR(5000)) AS "c2", CAST("PERSON"."GENDER_CONCEPT_ID" AS BIGINT) AS "c3", CAST("PERSON"."YEAR_OF_BIRTH" AS DOUBLE) AS "c4" FROM "CDM"."PERSON""#
    );
    assert_eq!(
        hana("select measurement_date::date, CAST(measurement_datetime AS DATE), CAST(unit_source_value AS VARCHAR), \
              measurement_datetime::VARCHAR \
              from h.cdm.measurement where measurement_date::date >= DATE '2020-01-01' and CAST('2021-01-01' AS DATE) > measurement_date::date"),
        r#"SELECT CAST("MEASUREMENT"."MEASUREMENT_DATE" AS DATE) AS "c1", CAST("MEASUREMENT"."MEASUREMENT_DATETIME" AS DATE) AS "c2", "MEASUREMENT"."UNIT_SOURCE_VALUE" AS "c3", "MEASUREMENT"."MEASUREMENT_DATETIME" AS "c4" FROM "CDM"."MEASUREMENT" WHERE CAST("MEASUREMENT"."MEASUREMENT_DATE" AS DATE) >= DATE '2020-01-01' AND CAST('2021-01-01' AS DATE) > CAST("MEASUREMENT"."MEASUREMENT_DATE" AS DATE)"#
    );
    for sql in [
        // DuckDB rounds a fraction, HANA truncates (text: see text_to_integer_casts).
        "select value_as_number::INTEGER from h.cdm.measurement",
        "select CAST(value_as_number AS VARCHAR) from h.cdm.measurement",
        // Already text on DuckDB, but still a DATE on HANA: not comparable with text.
        "select measurement_id from h.cdm.measurement where CAST(measurement_date AS VARCHAR) = '2020-01-01'",
        "select CAST(CAST(measurement_date AS VARCHAR) AS INTEGER) from h.cdm.measurement",
        "select CAST(unit_source_value AS DATE) from h.cdm.measurement",
        "select CAST('2020-1-1' AS DATE) from h.cdm.measurement",
        "select CAST(measurement_datetime AS TIMESTAMP) from h.cdm.measurement",
        // A DECIMAL other than as an output column (see decimal_output_columns).
        "select person_id from h.cdm.person where CAST(year_of_birth AS DECIMAL(10, 2)) > 1",
        "select CAST(year_of_birth AS TINYINT) from h.cdm.person",
        "select CAST(year_of_birth AS REAL) from h.cdm.person",
        "select [year_of_birth] from h.cdm.person",
        "select {'a': year_of_birth} from h.cdm.person",
        "select CAST(year_of_birth AS INTEGER[]) from h.cdm.person",
    ] {
        unsupported(sql);
    }
}

#[test]
fn text_functions() {
    assert_eq!(
        hana(
            "select trim(concept_code) from h.cdm.concept \
              where concept_code like 'a%' and concept_code not like '%b'"
        ),
        r#"SELECT TRIM("CONCEPT"."CONCEPT_CODE") AS "c1" FROM "CDM"."CONCEPT" WHERE "CONCEPT"."CONCEPT_CODE" LIKE 'a%' AND "CONCEPT"."CONCEPT_CODE" NOT LIKE '%b'"#
    );
    for sql in [
        // Case mapping differs (DuckDB: upper('ß') = 'ẞ').
        "select upper(concept_code) from h.cdm.concept",
        "select concept_id from h.cdm.concept where concept_code ilike 'a%'",
        "select concept_id from h.cdm.concept where concept_code not ilike 'a%'",
        // Characters outside the BMP may count differently.
        "select length(concept_code) from h.cdm.concept",
        "select substring(concept_code, 2, 3) from h.cdm.concept",
        "select concept_id from h.cdm.concept where concept_code like 'a_'",
        "select concept_id from h.cdm.concept where 'abc' like concept_code",
        // HANA past 5000 characters is unverified.
        "select concept_code || 'x' from h.cdm.concept",
        "select replace(concept_code, 'a', 'b') from h.cdm.concept",
        // HANA reads a quoted literal as VARCHAR.
        "select concept_id from h.cdm.concept where concept_code = 'ä'",
        "select concept_id from h.cdm.concept where concept_code like '€%'",
        "select trim(concept_code, 'x') from h.cdm.concept",
        "select ltrim(concept_code) from h.cdm.concept",
        "select concept_id from h.cdm.concept where concept_code like 'a!%' escape '!'",
        "select concept_id from h.cdm.concept where concept_code like 5",
        // A predicate, not a value.
        "select regexp_matches(concept_code, 'a') from h.cdm.concept",
        "select regexp_replace(concept_code, 'a', 'b') from h.cdm.concept",
        "select trim(value_source_value) from h.cdm.measurement",
    ] {
        unsupported(sql);
    }
}

/// `upper` of text compared with upper-case ASCII constants; `lower` never: see "Case
/// mapping".
#[test]
fn case_mapping() {
    // The corpus shape: UPPER(CAST(x AS VARCHAR)) = UPPER($1), of an integer and of text.
    assert_eq!(
        hana("select person_id from h.cdm.person where upper(cast(person_id as varchar)) = upper('1')"),
        r#"SELECT "PERSON"."PERSON_ID" AS "c1" FROM "CDM"."PERSON" WHERE UPPER(CAST("PERSON"."PERSON_ID" AS NVARCHAR(5000))) = UPPER('1')"#
    );
    assert_eq!(
        hana(
            "select concept_id from h.cdm.concept \
             where upper(cast(coalesce(concept_code, 'No matching concept') as varchar)) = upper('x') \
             and 'A-1' <> upper(concept_code)"
        ),
        r#"SELECT "CONCEPT"."CONCEPT_ID" AS "c1" FROM "CDM"."CONCEPT" WHERE UPPER(COALESCE("CONCEPT"."CONCEPT_CODE", 'No matching concept')) = UPPER('x') AND 'A-1' <> UPPER("CONCEPT"."CONCEPT_CODE")"#
    );
    assert_eq!(
        hana(
            "select concept_id from h.cdm.concept \
             where upper(concept_code) in ('A', upper('b')) and upper(concept_code) not in ('C')"
        ),
        r#"SELECT "CONCEPT"."CONCEPT_ID" AS "c1" FROM "CDM"."CONCEPT" WHERE UPPER("CONCEPT"."CONCEPT_CODE") IN ('A', UPPER('b')) AND UPPER("CONCEPT"."CONCEPT_CODE") NOT IN ('C')"#
    );
    // In a CASE, NOT, an ON, and with an ASCII constant on the mapped side.
    ok("select case when upper(concept_code) = 'A' then 1 else 0 end from h.cdm.concept");
    ok("select concept_id from h.cdm.concept where not (upper(concept_code) = 'A')");
    ok(
        "select c.concept_id from h.cdm.concept as c inner join h.cdm.person as p \
        on p.person_id = c.concept_id and upper(c.concept_code) = 'A'",
    );
    ok("select concept_id from h.cdm.concept where upper('a') = concept_code");
    ok("select concept_id from h.cdm.concept where upper(concept_code) = upper('abc')");
    ok("select concept_id from h.cdm.concept where (upper(concept_code)) = ('A')");
    for sql in [
        // As values.
        "select upper(concept_code) from h.cdm.concept",
        "select count(*) from h.cdm.concept group by upper(concept_code)",
        "select concept_id from h.cdm.concept where upper(concept_code) like 'A%'",
        "select concept_id from h.cdm.concept where upper(concept_code) < 'B'",
        "select concept_id from h.cdm.concept where upper(concept_code) between 'A' and 'B'",
        "select concept_id from h.cdm.concept where upper(concept_code) is null",
        "select concept_id from h.cdm.concept where trim(upper(concept_code)) = 'A'",
        "select concept_id from h.cdm.concept where upper(upper(concept_code)) = 'A'",
        // A constant with a lower-case letter, or lower of a literal (HANA may match a
        // filter on UPPER case-insensitively).
        "select concept_id from h.cdm.concept where upper(concept_code) = 'a'",
        "select concept_id from h.cdm.concept where 'Abc' = upper(concept_code)",
        "select concept_id from h.cdm.concept where upper(concept_code) in ('A', 'b')",
        "select concept_id from h.cdm.concept where upper(concept_code) not in ('kelvin')",
        "select concept_id from h.cdm.concept where upper(concept_code) = lower('A')",
        "select concept_id from h.cdm.concept where upper(concept_code) in (lower('A'))",
        // Neither side an ASCII constant.
        "select concept_id from h.cdm.concept where upper(concept_code) = upper(concept_code)",
        "select concept_id from h.cdm.concept where upper(concept_code) = concept_code",
        "select concept_id from h.cdm.concept where upper(concept_code) = 'Ä'",
        "select concept_id from h.cdm.concept where upper(concept_code) = upper('ä')",
        "select concept_id from h.cdm.concept where upper(concept_code) = null",
        // IN other than a list of ASCII constants.
        "select concept_id from h.cdm.concept where upper(concept_code) in ('A', concept_code)",
        "select concept_id from h.cdm.concept where upper(concept_code) in ('A', null)",
        "select concept_id from h.cdm.concept where upper(concept_code) in \
         (select concept_code from h.cdm.concept)",
        // Not of text: a HANA DATE or TIMESTAMP column, a number, a CHAR.
        "select measurement_id from h.cdm.measurement where upper(measurement_date) = '2020-01-01'",
        "select measurement_id from h.cdm.measurement \
         where upper(cast(measurement_datetime as varchar)) = 'X'",
        "select measurement_id from h.cdm.measurement where upper(value_source_value) = 'X'",
        "select measurement_id from h.cdm.measurement where upper(measurement_id) = '1'",
        // A parameter without a type.
        "select concept_id from h.cdm.concept where upper(concept_code) = upper($1)",
    ] {
        unsupported(sql);
    }
}

#[test]
fn regexp_matches() {
    assert_eq!(
        hana(
            "select concept_id from h.cdm.concept \
             where regexp_matches(concept_code, 'diab', 'i') \
             and regexp_matches(concept_code, '^(a|b)[0-9a-f]{2,3}\\.x?') \
             and regexp_matches(CAST(concept_id AS VARCHAR), 'x'' OR ''1''=''1', 'c')"
        ),
        r#"SELECT "CONCEPT"."CONCEPT_ID" AS "c1" FROM "CDM"."CONCEPT" WHERE "CONCEPT"."CONCEPT_CODE" LIKE_REGEXPR 'diab' FLAG 'i' AND "CONCEPT"."CONCEPT_CODE" LIKE_REGEXPR '^(a|b)[0-9a-f]{2,3}\.x?' AND CAST("CONCEPT"."CONCEPT_ID" AS NVARCHAR(5000)) LIKE_REGEXPR 'x'' OR ''1''=''1'"#
    );
    assert_eq!(
        hana("select concept_id from h.cdm.concept where regexp_matches(concept_code, '')"),
        r#"SELECT "CONCEPT"."CONCEPT_ID" AS "c1" FROM "CDM"."CONCEPT" WHERE "CONCEPT"."CONCEPT_CODE" LIKE_REGEXPR ''"#
    );
    ok("select concept_id from h.cdm.concept where not regexp_matches(concept_code, 'a')");
    ok("select case when regexp_matches(concept_code, 'a') then 1 else 0 end from h.cdm.concept");
    for sql in [
        // Not the portable subset.
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, 'a.c')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, 'a$')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, '[^a]')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, '\\d')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, '(a)\\1')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, '(?=a)')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, '(?i)a')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, '\\p{L}')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, 'ä')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, 'a*+')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, '(a+)*')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, 'a+b*')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, 'a**')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, '*a')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, '^*a')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, '(a){2}')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, 'a{256}')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, 'a{3,2}')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, 'a{,2}')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, '[a-Z]')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, '[z-a]')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, '[a-]')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, '[]a]')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, '[[:alpha:]]')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, '(a')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, 'a)')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, 'a]')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, 'a}')",
        // Not a literal, or other options.
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, concept_code)",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, NULL)",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, 'a', 'ic')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, 'a', 's')",
        "select concept_id from h.cdm.concept where regexp_matches(concept_code, 'a', concept_code)",
        // Not text.
        "select concept_id from h.cdm.concept where regexp_matches(concept_id, 'a')",
        "select measurement_id from h.cdm.measurement where regexp_matches(measurement_date, '2020')",
        "select measurement_id from h.cdm.measurement \
         where regexp_matches(CAST(measurement_date AS VARCHAR), '2020')",
    ] {
        unsupported(sql);
    }
}

#[test]
fn date_functions() {
    assert_eq!(
        hana(
            "select year(op.observation_period_start_date::date), \
              date_diff('day', op.observation_period_start_date::date, DATE '2020-01-01') \
              from h.cdm.observation_period op \
              where date_trunc('year', op.observation_period_start_date::date) = DATE '2020-01-01'"
        ),
        r#"SELECT YEAR(CAST("op"."OBSERVATION_PERIOD_START_DATE" AS DATE)) AS "c1", DAYS_BETWEEN(CAST("op"."OBSERVATION_PERIOD_START_DATE" AS DATE), DATE '2020-01-01') AS "c2" FROM "CDM"."OBSERVATION_PERIOD" AS "op" WHERE ADD_DAYS(CAST("op"."OBSERVATION_PERIOD_START_DATE" AS DATE), 1 - DAYOFYEAR(CAST("op"."OBSERVATION_PERIOD_START_DATE" AS DATE))) = DATE '2020-01-01'"#
    );
    assert_eq!(
        hana("with x as (select measurement_date::date as d, date_trunc('month', measurement_date::date) as m \
              from h.cdm.measurement) \
              select month(d), day(d), date_diff('month', d, m), date_diff('year', d, d), m::date from x where m < d"),
        r#"WITH "x" AS (SELECT CAST("MEASUREMENT"."MEASUREMENT_DATE" AS DATE) AS "d", ADD_DAYS(CAST("MEASUREMENT"."MEASUREMENT_DATE" AS DATE), 1 - DAYOFMONTH(CAST("MEASUREMENT"."MEASUREMENT_DATE" AS DATE))) AS "m" FROM "CDM"."MEASUREMENT") SELECT MONTH("x"."d") AS "c1", DAYOFMONTH("x"."d") AS "c2", ((YEAR("x"."m") - YEAR("x"."d")) * 12 + (MONTH("x"."m") - MONTH("x"."d"))) AS "c3", (YEAR("x"."d") - YEAR("x"."d")) AS "c4", CAST("x"."m" AS DATE) AS "c5" FROM "x" WHERE "x"."m" < "x"."d""#
    );
    // date_trunc is a TIMESTAMP on DuckDB ('2020-01-01 00:00:00' as text), a DATE on HANA.
    for sql in [
        "select date_trunc('year', measurement_date::date) from h.cdm.measurement",
        "select CAST(date_trunc('year', measurement_date::date) AS VARCHAR) from h.cdm.measurement",
        "with x as (select date_trunc('year', measurement_date::date) as m from h.cdm.measurement) \
         select CAST(m AS VARCHAR) from x",
        "with x as (select date_trunc('year', measurement_date::date) as m from h.cdm.measurement) \
         select m from x",
        "with x as (select date_trunc('year', measurement_date::date) as m from h.cdm.measurement) \
         select * from x",
        "with x as (select date_trunc('year', measurement_date::date) as m from h.cdm.measurement) \
         select x.* from x",
        "select max(date_trunc('year', measurement_date::date)) from h.cdm.measurement",
        "select coalesce(date_trunc('year', measurement_date::date), DATE '2020-01-01') from h.cdm.measurement",
    ] {
        unsupported(sql);
    }
    for sql in [
        // A HANA DATE column is text on DuckDB: year(VARCHAR) does not bind.
        "select year(measurement_date) from h.cdm.measurement",
        "select year(date_trunc('week', measurement_date::date)) from h.cdm.measurement",
        "select year(date_trunc('hour', measurement_date::date)) from h.cdm.measurement",
        "select date_diff('hour', measurement_date::date, measurement_date::date) from h.cdm.measurement",
        "select year(date_trunc(unit_source_value, measurement_date::date)) from h.cdm.measurement",
        // DuckDB's date is the session's time zone's.
        "select current_date from h.cdm.measurement",
        "select measurement_id from h.cdm.measurement where measurement_date::date = current_date",
        "select strftime(measurement_date::date, '%Y') from h.cdm.measurement",
        "select now() from h.cdm.measurement",
    ] {
        unsupported(sql);
    }
}

#[test]
fn arithmetic_and_division() {
    // DuckDB's `/` is DOUBLE division, for integers too.
    assert_eq!(
        hana(
            "select year_of_birth / 2, (year_of_birth + 1) * 2 - person_id, -year_of_birth \
              from h.cdm.person where year_of_birth - 1 > 1900"
        ),
        r#"SELECT CAST("PERSON"."YEAR_OF_BIRTH" AS DOUBLE) / CAST(2 AS DOUBLE) AS "c1", ("PERSON"."YEAR_OF_BIRTH" + 1) * 2 - "PERSON"."PERSON_ID" AS "c2", -"PERSON"."YEAR_OF_BIRTH" AS "c3" FROM "CDM"."PERSON" WHERE "PERSON"."YEAR_OF_BIRTH" - 1 > 1900"#
    );
    // A HANA DECIMAL is DOUBLE on DuckDB: cast where computed or compared, bare as an output.
    assert_eq!(
        hana(
            "select value_as_number * 2, 3 * range_low, range_low from h.cdm.measurement \
              where value_as_number > 0 and range_low <= value_as_number"
        ),
        r#"SELECT "MEASUREMENT"."VALUE_AS_NUMBER" * 2 AS "c1", 3 * CAST("MEASUREMENT"."RANGE_LOW" AS DOUBLE) AS "c2", "MEASUREMENT"."RANGE_LOW" AS "c3" FROM "CDM"."MEASUREMENT" WHERE "MEASUREMENT"."VALUE_AS_NUMBER" > 0 AND CAST("MEASUREMENT"."RANGE_LOW" AS DOUBLE) <= "MEASUREMENT"."VALUE_AS_NUMBER""#
    );
    // A negated numeric literal is a literal (never -0.0); a negated DOUBLE or DECIMAL is not.
    for sql in [
        "select person_id from h.cdm.person where year_of_birth > -2.5",
        "select person_id from h.cdm.person where year_of_birth > -(2.5)",
        "select person_id from h.cdm.person where year_of_birth > -2",
    ] {
        let p = ok(sql);
        assert!(p.sql.contains("-"), "{sql}: {}", p.sql);
    }
    // Not a negation's doing: a literal with an exponent is outside the literals translated.
    unsupported("select person_id from h.cdm.person where year_of_birth > -2.5e0");
    // A zero product or quotient may be -0.0 on DuckDB, 0.0 on HANA.
    for sql in [
        "select year_of_birth / 0 from h.cdm.person",
        "select year_of_birth / -2 from h.cdm.person",
        "select range_low / 2 from h.cdm.measurement",
        "select value_as_number / 2 from h.cdm.measurement",
        "select value_as_number * operator_concept_id from h.cdm.measurement",
        "select value_as_number * value_as_number from h.cdm.measurement",
        "select value_as_number * -2 from h.cdm.measurement",
        "select value_as_number * 0 from h.cdm.measurement",
    ] {
        unsupported(sql);
    }
    for sql in [
        "select year_of_birth // 2 from h.cdm.person",
        "select year_of_birth % 2 from h.cdm.person",
        "select year_of_birth * 1.5 from h.cdm.person",
        "select year_of_birth / 1.5 from h.cdm.person",
        "select quantity * 2 from h.cdm.measurement",
        "select quantity / quantity from h.cdm.measurement",
        "select value_as_number * measurement_id from h.cdm.measurement",
        "select year_of_birth + null from h.cdm.person",
        "select unit_source_value + 1 from h.cdm.measurement",
    ] {
        unsupported(sql);
    }
}

#[test]
fn approximate_numbers_compare_only_with_their_own_kind() {
    // DuckDB compares FLOAT with a literal as FLOAT (0.1::FLOAT = 0.1).
    for sql in [
        "select measurement_id from h.cdm.measurement where quantity = 0.1",
        "select measurement_id from h.cdm.measurement where quantity = 1",
        "select measurement_id from h.cdm.measurement where quantity = value_as_number",
        "select measurement_id from h.cdm.measurement where value_as_number = 0.1",
        "select measurement_id from h.cdm.measurement where value_as_number = measurement_id",
    ] {
        unsupported(sql);
    }
    assert_eq!(
        hana("select measurement_id from h.cdm.measurement where quantity < quantity and value_as_number = operator_concept_id"),
        r#"SELECT "MEASUREMENT"."MEASUREMENT_ID" AS "c1" FROM "CDM"."MEASUREMENT" WHERE "MEASUREMENT"."QUANTITY" < "MEASUREMENT"."QUANTITY" AND "MEASUREMENT"."VALUE_AS_NUMBER" = "MEASUREMENT"."OPERATOR_CONCEPT_ID""#
    );
}

#[test]
fn temporal_columns_compare_only_with_their_own_type() {
    // DuckDB compares the ISO text of HANA DATE, TIME and TIMESTAMP columns (every fractional
    // digit of a TIMESTAMP kept), which orders as HANA's values do.
    assert_eq!(
        hana("select m.measurement_id from h.cdm.measurement m, h.cdm.measurement n \
              where m.measurement_date < n.measurement_date and m.measurement_time = n.measurement_time \
              and m.measurement_datetime >= n.measurement_datetime order by m.measurement_datetime"),
        r#"SELECT "m"."MEASUREMENT_ID" AS "c1" FROM "CDM"."MEASUREMENT" AS "m", "CDM"."MEASUREMENT" AS "n" WHERE "m"."MEASUREMENT_DATE" < "n"."MEASUREMENT_DATE" AND "m"."MEASUREMENT_TIME" = "n"."MEASUREMENT_TIME" AND "m"."MEASUREMENT_DATETIME" >= "n"."MEASUREMENT_DATETIME" ORDER BY "m"."MEASUREMENT_DATETIME" NULLS LAST"#
    );
    for sql in [
        "select measurement_id from h.cdm.measurement where measurement_time = measurement_date",
        // Ruling K: text on DuckDB, chronological on HANA.
        "select measurement_id from h.cdm.measurement where measurement_datetime > measurement_date",
        "select measurement_id from h.cdm.measurement where measurement_date < measurement_datetime",
        "select measurement_id from h.cdm.measurement where measurement_date = '2020-01-15'",
        "select measurement_id from h.cdm.measurement where measurement_datetime = '2020-01-15 10:00:00'",
        "select measurement_id from h.cdm.measurement where measurement_date in ('2020-01-15')",
        "select measurement_id from h.cdm.measurement where measurement_date between '2020-01-01' and '2020-12-31'",
        "select measurement_id from h.cdm.measurement where measurement_date = measurement_date::date",
        "select measurement_id from h.cdm.measurement where measurement_time = '10:00:00'",
        "select measurement_id from h.cdm.measurement where measurement_date = DATE '2020-01-01'",
        "select measurement_id from h.cdm.measurement where measurement_date = unit_source_value",
    ] {
        unsupported(sql);
    }
}

#[test]
fn unknown_types_are_selected_but_not_computed() {
    // CHAR pads, ALPHANUM compares digits as numbers: only selected as they are.
    assert_eq!(
        hana("select value_source_value from h.cdm.measurement"),
        r#"SELECT "MEASUREMENT"."VALUE_SOURCE_VALUE" AS "c1" FROM "CDM"."MEASUREMENT""#
    );
    for sql in [
        "select measurement_id from h.cdm.measurement where value_source_value = 'a'",
        "select value_source_value from h.cdm.measurement group by value_source_value",
        "select value_source_value from h.cdm.measurement order by value_source_value",
        "select distinct value_source_value from h.cdm.measurement",
        "select coalesce(value_source_value, value_source_value) from h.cdm.measurement",
    ] {
        unsupported(sql);
    }
}

#[test]
fn conditional_expressions() {
    assert_eq!(
        hana("select coalesce(year_of_birth, person_id, 0), \
              case when year_of_birth < 1950 then 'old' when year_of_birth is null then null else 'young' end, \
              case gender_concept_id when 8507 then 1 else 2 end \
              from h.cdm.person where year_of_birth between 1900 and 2000 and gender_concept_id not in (1, 2)"),
        r#"SELECT COALESCE("PERSON"."YEAR_OF_BIRTH", "PERSON"."PERSON_ID", 0) AS "c1", CASE WHEN "PERSON"."YEAR_OF_BIRTH" < 1950 THEN 'old' WHEN "PERSON"."YEAR_OF_BIRTH" IS NULL THEN NULL ELSE 'young' END AS "c2", CASE "PERSON"."GENDER_CONCEPT_ID" WHEN 8507 THEN 1 ELSE 2 END AS "c3" FROM "CDM"."PERSON" WHERE "PERSON"."YEAR_OF_BIRTH" BETWEEN 1900 AND 2000 AND "PERSON"."GENDER_CONCEPT_ID" NOT IN (1, 2)"#
    );
    for sql in [
        // DuckDB's type of mixed results is a DECIMAL or a VARCHAR conversion.
        "select case when year_of_birth > 1 then 1 else 1.5 end from h.cdm.person",
        "select case when year_of_birth > 1 then 1 else 'a' end from h.cdm.person",
        "select coalesce(year_of_birth, '0') from h.cdm.person",
        "select case when year_of_birth then 1 end from h.cdm.person",
        "select case year_of_birth when '1' then 1 end from h.cdm.person",
        "select coalesce(null, null) from h.cdm.person",
        "select person_id from h.cdm.person where year_of_birth in (1, '2')",
        "select person_id from h.cdm.person where year_of_birth between '1' and 2",
    ] {
        unsupported(sql);
    }
}

#[test]
fn subqueries() {
    assert_eq!(
        hana("select person_id from h.cdm.person p where person_id in (select person_id from h.cdm.observation_period) \
              and not exists (select 1 from h.cdm.observation_period op where op.person_id = p.person_id)"),
        r#"SELECT "p"."PERSON_ID" AS "c1" FROM "CDM"."PERSON" AS "p" WHERE "p"."PERSON_ID" IN (SELECT "OBSERVATION_PERIOD"."PERSON_ID" AS "person_id" FROM "CDM"."OBSERVATION_PERIOD") AND NOT EXISTS(SELECT 1 FROM "CDM"."OBSERVATION_PERIOD" AS "op" WHERE "op"."PERSON_ID" = "p"."PERSON_ID")"#
    );
    for sql in [
        "select person_id from h.cdm.person where person_id in (select person_id, year_of_birth from h.cdm.person)",
        "select person_id from h.cdm.person where person_id in (select concept_code from h.cdm.concept)",
        "select person_id from h.cdm.person where person_id in (select person_id from h.cdm.person order by 1)",
        "select person_id from h.cdm.person where exists (select count(*) from h.cdm.concept)",
        // DuckDB binds the select list of EXISTS.
        "select person_id from h.cdm.person where exists (select no_such_column from h.cdm.concept)",
        "select person_id from h.cdm.person where exists (select person_id from h.cdm.person p2, h.cdm.observation_period)",
        // HANA would read "c" as the subquery's table.
        "select person_id from h.cdm.person c where exists (select 1 from h.cdm.concept c where year_of_birth = concept_id)",
        "select (select max(person_id) from h.cdm.person) from h.cdm.person",
    ] {
        unsupported(sql);
    }
}

#[test]
fn derived_tables() {
    assert_eq!(
        hana("select t.x, y from (select person_id as x, year_of_birth + 1 as y from h.cdm.person where gender_concept_id = 8507) t \
              where t.x > 1"),
        r#"SELECT "t"."x" AS "c1", "t"."y" AS "c2" FROM (SELECT "PERSON"."PERSON_ID" AS "x", "PERSON"."YEAR_OF_BIRTH" + 1 AS "y" FROM "CDM"."PERSON" WHERE "PERSON"."GENDER_CONCEPT_ID" = 8507) AS "t" WHERE "t"."x" > 1"#
    );
    assert_eq!(
        hana("select p.person_id, c.n from h.cdm.person p join (select gender_concept_id as g, count(*) as n \
              from h.cdm.person group by gender_concept_id) c on c.g = p.gender_concept_id"),
        r#"SELECT "p"."PERSON_ID" AS "c1", "c"."n" AS "c2" FROM "CDM"."PERSON" AS "p" INNER JOIN (SELECT "PERSON"."GENDER_CONCEPT_ID" AS "g", COUNT(*) AS "n" FROM "CDM"."PERSON" GROUP BY "PERSON"."GENDER_CONCEPT_ID") AS "c" ON "c"."g" = "p"."GENDER_CONCEPT_ID""#
    );
    // A HANA DECIMAL passed through a derived table reaches the output bare.
    assert_eq!(
        hana("select r from (select range_low as r from h.cdm.measurement) m"),
        r#"SELECT "m"."r" AS "c1" FROM (SELECT "MEASUREMENT"."RANGE_LOW" AS "r" FROM "CDM"."MEASUREMENT") AS "m""#
    );
    for sql in [
        "select x from (select person_id as x from h.cdm.person)",
        // A scope of its own: no lateral reference to the tables around it.
        "select p.person_id from h.cdm.person p, (select op.person_id from h.cdm.observation_period op where op.person_id = p.person_id) q",
        "select * from (select count(*) from h.cdm.person) t",
        "select * from (select person_id from h.cdm.person union select person_id from h.cdm.person) t",
        "select * from (select person_id from h.cdm.person) t(a)",
        "select * from (select person_id from h.cdm.person) p, h.cdm.person p",
    ] {
        unsupported(sql);
    }
}

#[test]
fn row_number_window() {
    // Grouped by the partition and order keys: the order is total.
    assert_eq!(
        hana("select gender_concept_id, year_of_birth, row_number() over (partition by gender_concept_id order by year_of_birth desc) \
              from h.cdm.person group by gender_concept_id, year_of_birth"),
        r#"SELECT "PERSON"."GENDER_CONCEPT_ID" AS "c1", "PERSON"."YEAR_OF_BIRTH" AS "c2", ROW_NUMBER() OVER (PARTITION BY "PERSON"."GENDER_CONCEPT_ID" ORDER BY "PERSON"."YEAR_OF_BIRTH" DESC NULLS LAST) AS "c3" FROM "CDM"."PERSON" GROUP BY "PERSON"."GENDER_CONCEPT_ID", "PERSON"."YEAR_OF_BIRTH""#
    );
    for sql in [
        // Ties may be numbered either way.
        "select person_id, row_number() over (partition by gender_concept_id order by year_of_birth desc, person_id) from h.cdm.person",
        "select row_number() over () from h.cdm.person",
        "select gender_concept_id, row_number() over (order by gender_concept_id) from h.cdm.person group by gender_concept_id, year_of_birth",
        "select row_number() over (order by person_id rows between unbounded preceding and current row) from h.cdm.person",
        "select person_id from h.cdm.person qualify row_number() over (order by person_id) = 1",
    ] {
        unsupported(sql);
    }
}

/// The construct a statement declines with.
fn declined(sql: &str) -> String {
    match tr(sql) {
        Err(TranslateError::Unsupported { construct, .. }) => construct,
        other => panic!("{sql}: {other:?}"),
    }
}

#[test]
fn approximate_keys_are_not_total() {
    // Exact keys: an order by every GROUP BY key, or by every output column, is total.
    ok("select measurement_id from h.cdm.measurement group by measurement_id order by measurement_id limit 1");
    ok("select operator_concept_id from h.cdm.measurement order by operator_concept_id limit 2");
    ok("select measurement_id, row_number() over (order by measurement_id) from h.cdm.measurement \
        group by measurement_id");
    // DOUBLE and REAL: -0.0 and 0.0 are one group and peers, but not the same bits.
    for sql in [
        "select value_as_number from h.cdm.measurement group by value_as_number order by value_as_number limit 1",
        "select distinct value_as_number from h.cdm.measurement order by value_as_number limit 1",
        "select value_as_number from h.cdm.measurement order by value_as_number desc limit 2",
        "select quantity from h.cdm.measurement order by quantity limit 2",
        "with c as (select quantity from h.cdm.measurement group by quantity order by quantity limit 1) select quantity from c",
    ] {
        let c = declined(sql);
        assert!(c.contains("LIMIT or OFFSET without an ORDER BY"), "{sql}: {c}");
    }
    let sql = "select value_as_number, row_number() over (order by value_as_number) \
               from h.cdm.measurement group by value_as_number";
    let c = declined(sql);
    assert!(
        c.contains("row_number() whose order is not total"),
        "{sql}: {c}"
    );
}

#[test]
fn aggregate_and_rank_windows() {
    assert_eq!(
        hana("select person_id, count(*) over (partition by gender_concept_id), count(1) over (partition by current_user) \
              from h.cdm.person"),
        r#"SELECT "PERSON"."PERSON_ID" AS "c1", COUNT(*) OVER (PARTITION BY "PERSON"."GENDER_CONCEPT_ID") AS "c2", COUNT(1) OVER () AS "c3" FROM "CDM"."PERSON""#
    );
    assert_eq!(
        hana("select sum(year_of_birth) over (order by person_id), avg(year_of_birth) over (partition by gender_concept_id) \
              from h.cdm.person"),
        r#"SELECT CAST(SUM("PERSON"."YEAR_OF_BIRTH") OVER (ORDER BY "PERSON"."PERSON_ID" NULLS LAST) AS BIGINT) AS "c1", (CAST(SUM("PERSON"."YEAR_OF_BIRTH") OVER (PARTITION BY "PERSON"."GENDER_CONCEPT_ID") AS DOUBLE) / CAST(COUNT("PERSON"."YEAR_OF_BIRTH") OVER (PARTITION BY "PERSON"."GENDER_CONCEPT_ID") AS DOUBLE)) AS "c2" FROM "CDM"."PERSON""#
    );
    // The whole partition: the order changes nothing.
    assert_eq!(
        hana("select max(year_of_birth) over (order by person_id rows between unbounded preceding and unbounded following) \
              from h.cdm.person"),
        r#"SELECT MAX("PERSON"."YEAR_OF_BIRTH") OVER () AS "c1" FROM "CDM"."PERSON""#
    );
    // DuckDB's default frame, written out.
    assert_eq!(
        hana("select min(year_of_birth) over (order by person_id range between unbounded preceding and current row) \
              from h.cdm.person"),
        r#"SELECT MIN("PERSON"."YEAR_OF_BIRTH") OVER (ORDER BY "PERSON"."PERSON_ID" NULLS LAST) AS "c1" FROM "CDM"."PERSON""#
    );
    assert_eq!(
        hana("select rank() over (order by year_of_birth), \
              dense_rank() over (partition by gender_concept_id order by year_of_birth desc nulls first) from h.cdm.person"),
        r#"SELECT RANK() OVER (ORDER BY "PERSON"."YEAR_OF_BIRTH" NULLS LAST) AS "c1", DENSE_RANK() OVER (PARTITION BY "PERSON"."GENDER_CONCEPT_ID" ORDER BY "PERSON"."YEAR_OF_BIRTH" DESC NULLS FIRST) AS "c2" FROM "CDM"."PERSON""#
    );
    // A HANA DECIMAL reaching the output through a window's max stays a DECIMAL.
    assert_eq!(
        hana("select max(range_low) over (partition by measurement_id) from h.cdm.measurement"),
        r#"SELECT MAX("MEASUREMENT"."RANGE_LOW") OVER (PARTITION BY "MEASUREMENT"."MEASUREMENT_ID") AS "c1" FROM "CDM"."MEASUREMENT""#
    );
    // A window over a grouped query.
    assert_eq!(
        hana("select gender_concept_id, count(*), count(1) over () from h.cdm.person group by gender_concept_id"),
        r#"SELECT "PERSON"."GENDER_CONCEPT_ID" AS "c1", COUNT(*) AS "c2", COUNT(1) OVER () AS "c3" FROM "CDM"."PERSON" GROUP BY "PERSON"."GENDER_CONCEPT_ID""#
    );
    for sql in [
        "select rank() over () from h.cdm.person",
        "select count(distinct person_id) over () from h.cdm.person",
        "select sum(range_low) over () from h.cdm.measurement",
        "select avg(person_id) over () from h.cdm.person",
        "select ntile(2) over (order by person_id) from h.cdm.person",
        "select sum(year_of_birth) over (order by person_id rows between unbounded preceding and current row) from h.cdm.person",
        "select sum(year_of_birth) over (order by person_id rows between 1 preceding and 1 following) from h.cdm.person",
        "select rank() over (order by person_id range between unbounded preceding and unbounded following) from h.cdm.person",
        "select count(*) over w from h.cdm.person window w as (order by person_id)",
    ] {
        unsupported(sql);
    }
}

#[test]
fn distinct_and_computed_items() {
    assert_eq!(
        hana("select distinct gender_concept_id, year_of_birth + 1 as y from h.cdm.person"),
        r#"SELECT DISTINCT "PERSON"."GENDER_CONCEPT_ID" AS "c1", "PERSON"."YEAR_OF_BIRTH" + 1 AS "c2" FROM "CDM"."PERSON""#
    );
    // A WITH query names computed items.
    assert_eq!(
        hana("with c as (select gender_concept_id as g, count(*) as n from h.cdm.person group by gender_concept_id) \
              select g from c where n > 1"),
        r#"WITH "c" AS (SELECT "PERSON"."GENDER_CONCEPT_ID" AS "g", COUNT(*) AS "n" FROM "CDM"."PERSON" GROUP BY "PERSON"."GENDER_CONCEPT_ID") SELECT "c"."g" AS "c1" FROM "c" WHERE "c"."n" > 1"#
    );
    unsupported("with c as (select count(*) from h.cdm.person) select * from c");
}

#[test]
fn deferred_task_1_cases() {
    // A predicate is not an operand of IS NULL.
    unsupported("select person_id from h.cdm.person where (person_id = 1) is null");
    // A parenthesised position is a position on DuckDB.
    unsupported("select person_id from h.cdm.person group by (1)");
    unsupported("select person_id from h.cdm.person order by (1)");
    unsupported("select person_id from h.cdm.person order by ((2))");
    // Select-list aliases in GROUP BY, HAVING and ORDER BY: see `select_list_aliases`.
    unsupported("select count(*) as person_id from h.cdm.person having person_id > 1");
    // A column's alias of its own name reads the same either way.
    assert_eq!(
        hana("select year_of_birth as year_of_birth from h.cdm.person order by year_of_birth"),
        r#"SELECT "PERSON"."YEAR_OF_BIRTH" AS "c1" FROM "CDM"."PERSON" ORDER BY "PERSON"."YEAR_OF_BIRTH" NULLS LAST"#
    );
}

#[test]
fn select_list_aliases() {
    // A bare ORDER BY alias is the select item, before a column of that name.
    assert_eq!(
        hana("select year_of_birth as person_id from h.cdm.person order by person_id"),
        r#"SELECT "PERSON"."YEAR_OF_BIRTH" AS "c1" FROM "CDM"."PERSON" ORDER BY "PERSON"."YEAR_OF_BIRTH" NULLS LAST"#
    );
    assert_eq!(
        hana("select -year_of_birth as y from h.cdm.person order by y desc"),
        r#"SELECT -"PERSON"."YEAR_OF_BIRTH" AS "c1" FROM "CDM"."PERSON" ORDER BY -"PERSON"."YEAR_OF_BIRTH" DESC NULLS LAST"#
    );
    // Inside an ORDER BY expression, the column comes first.
    assert_eq!(
        hana("select year_of_birth as person_id from h.cdm.person order by person_id + 0"),
        r#"SELECT "PERSON"."YEAR_OF_BIRTH" AS "c1" FROM "CDM"."PERSON" ORDER BY "PERSON"."PERSON_ID" + 0 NULLS LAST"#
    );
    // An aggregate's alias in ORDER BY.
    assert_eq!(
        hana(
            "select gender_concept_id, count(*) as n from h.cdm.person \
             group by gender_concept_id order by n, gender_concept_id"
        ),
        r#"SELECT "PERSON"."GENDER_CONCEPT_ID" AS "c1", COUNT(*) AS "c2" FROM "CDM"."PERSON" GROUP BY "PERSON"."GENDER_CONCEPT_ID" ORDER BY COUNT(*) NULLS LAST, "PERSON"."GENDER_CONCEPT_ID" NULLS LAST"#
    );
    // A bare GROUP BY name: the column first, else the select item.
    assert_eq!(
        hana("select person_id * 0 as person_id, count(*) from h.cdm.person group by person_id"),
        r#"SELECT "PERSON"."PERSON_ID" * 0 AS "c1", COUNT(*) AS "c2" FROM "CDM"."PERSON" GROUP BY "PERSON"."PERSON_ID""#
    );
    assert_eq!(
        hana("select person_id * 0 as z, count(*) from h.cdm.person group by z"),
        r#"SELECT "PERSON"."PERSON_ID" * 0 AS "c1", COUNT(*) AS "c2" FROM "CDM"."PERSON" GROUP BY "PERSON"."PERSON_ID" * 0"#
    );
    // The D2E shape: an ORDER BY alias in a derived table, kept by the statement.
    let sql = hana(
        r#"select b."value" from (select distinct (concept_id) as "value", count(*) as n from h.cdm.concept group by concept_id order by "value" asc nulls first) as b where b.n >= 1"#,
    );
    assert!(
        sql.ends_with(r#" ORDER BY "b"."value" NULLS FIRST"#),
        "{sql}"
    );
    // The same over text: HANA orders text differently.
    unsupported(
        r#"select b."value" from (select distinct (concept_code) as "value", count(distinct concept_id) as n from h.cdm.concept group by concept_code order by "value" asc nulls first) as b where b.n >= 1"#,
    );
    // DuckDB reads `(a)` as `a`.
    assert_eq!(
        hana("select -year_of_birth as person_id from h.cdm.person order by (person_id)"),
        r#"SELECT -"PERSON"."YEAR_OF_BIRTH" AS "c1" FROM "CDM"."PERSON" ORDER BY -"PERSON"."YEAR_OF_BIRTH" NULLS LAST"#
    );
    for sql in [
        // The alias inside an expression, with no column of that name.
        "select -year_of_birth as y from h.cdm.person order by y + 0",
        "select -year_of_birth as y, count(*) from h.cdm.person group by y + 0",
        // An aggregate's alias in GROUP BY (an error on DuckDB), a window function's anywhere.
        "select count(*) as n from h.cdm.person group by n",
        "select person_id, rank() over (order by person_id) as r from h.cdm.person order by r",
        // Two items of that name.
        "select person_id as x, year_of_birth as x from h.cdm.person order by x",
        // HAVING: HANA's reading is not verified.
        "select gender_concept_id as g, count(*) from h.cdm.person group by gender_concept_id having g > 1",
        "select gender_concept_id, count(*) as n from h.cdm.person group by gender_concept_id having n > 1",
    ] {
        unsupported(sql);
    }
}

/// An inner ORDER BY is kept: written at the top where the statement keeps the order of its
/// one table, else unsupported.
#[test]
fn inner_order() {
    assert_eq!(
        hana("select x.p from (select person_id as p from h.cdm.person order by p desc) as x where x.p > 1"),
        r#"SELECT "x"."p" AS "c1" FROM (SELECT "PERSON"."PERSON_ID" AS "p" FROM "CDM"."PERSON") AS "x" WHERE "x"."p" > 1 ORDER BY "x"."p" DESC NULLS LAST"#
    );
    assert_eq!(
        hana("with c as (select person_id from h.cdm.person order by person_id) select * from c"),
        r#"WITH "c" AS (SELECT "PERSON"."PERSON_ID" AS "person_id" FROM "CDM"."PERSON") SELECT "c"."person_id" AS "c1" FROM "c" ORDER BY "c"."person_id" NULLS LAST"#
    );
    // Through a derived table of a derived table.
    let sql = hana(
        "select y.p from (select x.p from (select person_id as p from h.cdm.person order by p) as x) as y",
    );
    assert!(sql.ends_with(r#" ORDER BY "y"."p" NULLS LAST"#), "{sql}");
    // An order of the statement's own supersedes it; IN reads no order.
    ok("select x.p from (select person_id as p from h.cdm.person order by p) as x order by x.p desc");
    ok("select person_id from h.cdm.person where person_id in \
        (select x.p from (select person_id as p from h.cdm.person order by p) as x)");
    for sql in [
        // The statement does not keep the order.
        "select count(*) from (select person_id as p from h.cdm.person order by p) as x",
        "select x.p, count(*) from (select person_id as p from h.cdm.person order by p) as x group by x.p",
        "select distinct x.p from (select person_id as p from h.cdm.person order by p) as x",
        "select x.p from (select person_id as p from h.cdm.person order by p) as x, h.cdm.person as q",
        "select x.p from (select person_id as p from h.cdm.person order by p) as x \
         inner join h.cdm.person as q on q.person_id = x.p",
        "select x.p, row_number() over (order by x.p) from (select person_id as p from h.cdm.person order by p) as x",
        // A subquery, which DuckDB plans as a SEMI, ANTI or MARK join.
        "select x.p from (select person_id as p from h.cdm.person order by p) as x \
         where x.p in (select person_id from h.cdm.person)",
        "select x.p from (select person_id as p from h.cdm.person order by p) as x \
         where x.p not in (select person_id from h.cdm.person)",
        "select x.p from (select person_id as p from h.cdm.person order by p) as x \
         where exists (select 1 from h.cdm.person as q where q.person_id = x.p)",
        "select x.p from (select person_id as p from h.cdm.person order by p) as x \
         where not exists (select 1 from h.cdm.person as q where q.person_id = x.p)",
        "with c as (select person_id as p from h.cdm.person order by p) \
         select c.p from c where c.p > (select min(person_id) from h.cdm.person)",
        "select x.p, (select max(person_id) from h.cdm.person) from \
         (select person_id as p from h.cdm.person order by p) as x",
        // Not on an output column, or of text.
        "select x.p from (select person_id as p from h.cdm.person order by year_of_birth) as x",
        "select x.c from (select concept_code as c from h.cdm.concept order by c) as x",
    ] {
        unsupported(sql);
    }
}

/// The subquery that keeps an inner ORDER BY from the top is found nested in `AND`, `OR`,
/// `NOT` or `CASE` of the reader's `WHERE`: each statement translates without the inner order
/// (so the subquery itself is accepted) and is unsupported with it.
#[test]
fn inner_order_nested_where_subquery() {
    for filter in [
        "x.p > 1 and x.p in (select person_id from h.cdm.person)",
        "x.p = 1 or exists (select 1 from h.cdm.person as q where q.person_id = x.p)",
        "x.p > 1 and (x.p < 9 or not (x.p in (select person_id from h.cdm.person)))",
        "case when x.p in (select person_id from h.cdm.person) then 1 else 0 end = 1",
    ] {
        ok(&format!(
            "select x.p from (select person_id as p from h.cdm.person) as x where {filter}"
        ));
        unsupported(&format!(
            "select x.p from (select person_id as p from h.cdm.person order by p) as x \
             where {filter}"
        ));
    }
}

#[test]
fn unsupported_duckdb_features() {
    for sql in [
        "select person_id from h.cdm.person using sample 10",
        "select * from read_csv('x.csv')",
        "select * from read_parquet('x.parquet')",
        "select person_id from h.cdm.person qualify person_id = 1",
        "select list_value(person_id) from h.cdm.person",
        "select regexp_full_match(concept_code, 'a') from h.cdm.concept",
        "select person_id from h.cdm.person where person_id = 2147483648",
        // DuckDB negates 0.0 to -0.0, HANA to 0.0.
        "select -value_as_number from h.cdm.measurement",
        "select -range_low from h.cdm.measurement",
    ] {
        unsupported(sql);
    }
}

/// Ruling N: a HANA DECIMAL reaching an output column unchanged is written without its
/// `CAST(… AS DOUBLE)`, so trex's scan converts HANA's DECIMAL as on the DuckDB path.
#[test]
fn bare_decimal_output_is_not_cast() {
    const D: &str = r#""MEASUREMENT"."RANGE_LOW""#;
    const CD: &str = r#"CAST("MEASUREMENT"."RANGE_LOW" AS DOUBLE)"#;
    const FROM: &str = r#"FROM "CDM"."MEASUREMENT""#;
    for (sql, expected) in [
        (
            "select range_low from h.cdm.measurement",
            format!(r#"SELECT {D} AS "c1" {FROM}"#),
        ),
        (
            "select min(range_low), max(m.range_low) from h.cdm.measurement as m",
            r#"SELECT MIN("m"."RANGE_LOW") AS "c1", MAX("m"."RANGE_LOW") AS "c2" FROM "CDM"."MEASUREMENT" AS "m""#
                .to_string(),
        ),
        (
            "select coalesce(range_low, null), case when measurement_id > 1 then range_low end \
             from h.cdm.measurement",
            format!(
                r#"SELECT COALESCE({D}, NULL) AS "c1", CASE WHEN "MEASUREMENT"."MEASUREMENT_ID" > 1 THEN {D} END AS "c2" {FROM}"#
            ),
        ),
        // Grouped: bare inside min/max only; the grouped column stays as GROUP BY writes it.
        (
            "select range_low, max(range_low) from h.cdm.measurement group by range_low",
            format!(r#"SELECT {CD} AS "c1", MAX({D}) AS "c2" {FROM} GROUP BY {CD}"#),
        ),
        // DISTINCT, computed, compared, ordered: cast.
        (
            "select distinct range_low from h.cdm.measurement",
            format!(r#"SELECT DISTINCT {CD} AS "c1" {FROM}"#),
        ),
        (
            "select range_low * 2 from h.cdm.measurement where range_low > 1 \
             order by range_low",
            format!(
                r#"SELECT {CD} * 2 AS "c1" {FROM} WHERE {CD} > 1 ORDER BY {CD} NULLS LAST"#
            ),
        ),
        // Two DECIMAL columns may differ in precision and scale: cast.
        (
            "select coalesce(a.range_low, b.range_low) from h.cdm.measurement as a, \
             h.cdm.measurement as b",
            r#"SELECT COALESCE(CAST("a"."RANGE_LOW" AS DOUBLE), CAST("b"."RANGE_LOW" AS DOUBLE)) AS "c1" FROM "CDM"."MEASUREMENT" AS "a", "CDM"."MEASUREMENT" AS "b""#
                .to_string(),
        ),
        // A WITH query's bare DECIMAL column is cast where it is read, and bare again as an output.
        (
            "with w as (select range_low from h.cdm.measurement) \
             select range_low, range_low * 2 from w",
            format!(
                r#"WITH "w" AS (SELECT {D} AS "range_low" {FROM}) SELECT "w"."range_low" AS "c1", CAST("w"."range_low" AS DOUBLE) * 2 AS "c2" FROM "w""#
            ),
        ),
        // An IN subquery compares: cast.
        (
            "select measurement_id from h.cdm.measurement \
             where value_as_number in (select range_low from h.cdm.measurement)",
            format!(
                r#"SELECT "MEASUREMENT"."MEASUREMENT_ID" AS "c1" {FROM} WHERE "MEASUREMENT"."VALUE_AS_NUMBER" IN (SELECT {CD} AS "range_low" {FROM})"#
            ),
        ),
    ] {
        assert_eq!(hana(sql), expected, "{sql}");
    }
    // Through `*` and `t.*`.
    for (sql, q) in [
        ("select * from h.cdm.measurement", r#""MEASUREMENT""#),
        ("select m.* from h.cdm.measurement as m", r#""m""#),
    ] {
        let p = ok(sql);
        assert!(
            p.sql.contains(&format!(r#"{q}."RANGE_LOW" AS "c3""#)),
            "{sql}: {}",
            p.sql
        );
        assert!(!p.sql.contains("AS DOUBLE"), "{sql}: {}", p.sql);
    }
}

/// The `Debug` of a parameter value shows its kind and a text's length, never the value.
#[test]
fn parameter_values_are_redacted_in_debug() {
    assert_eq!(
        format!("{:?}", ParamValue::Text("secret")),
        "Text(<6 bytes>)"
    );
    assert_eq!(
        format!("{:?}", ParamValue::Integer(8532)),
        "Integer(<redacted>)"
    );
    assert_eq!(format!("{:?}", ParamValue::Null), "Null");
    let shown = format!(
        "{:?}",
        [ParamValue::Text("secret"), ParamValue::Integer(8532)]
    );
    assert!(
        !shown.contains("secret") && !shown.contains("8532"),
        "{shown}"
    );
}

/// A parameter inside a GROUP BY item, or in the item a GROUP BY alias names, is unsupported:
/// each `?` is its own expression to HANA.
#[test]
fn parameters_in_group_by_items() {
    use DuckDbParamType as T;
    for sql in [
        "select concept_id + $1 as v, count(*) as n from h.cdm.concept group by concept_id + $1",
        "select concept_id + $1 as v, count(*) as n from h.cdm.concept group by v",
        "select count(*) as n from h.cdm.concept group by $1",
    ] {
        assert_unsupported(with_params(sql, &[T::Integer]), sql);
    }
    // A parameter beside the group is fine.
    ok_params(
        "select concept_id + $1 as v, count(*) as n from h.cdm.concept group by concept_id",
        &[T::Integer],
    );
}

/// `CAST(text AS SMALLINT | INTEGER | BIGINT)`: canonical integer text only, any other text a
/// HANA error (see "Text to integer").
#[test]
fn text_to_integer_casts() {
    let check = |s: &str, digits: usize, max: &str, min: &str| {
        format!(
            "CASE WHEN {s} LIKE_REGEXPR '^(0|-?[1-9][0-9]{{0,{}}})\\z' THEN {s} \
             WHEN {s} LIKE_REGEXPR '^[1-9][0-9]{{{}}}\\z' AND {s} <= '{max}' THEN {s} \
             WHEN {s} LIKE_REGEXPR '^-[1-9][0-9]{{{}}}\\z' AND {s} <= '-{min}' THEN {s} \
             WHEN {s} IS NOT NULL THEN CONCAT({s}, 'x') END",
            digits - 2,
            digits - 1,
            digits - 1
        )
    };
    let code = r#""CONCEPT"."CONCEPT_CODE""#;
    assert_eq!(
        hana("select cast(concept_code as int) from h.cdm.concept"),
        format!(
            r#"SELECT CAST({} AS INTEGER) AS "c1" FROM "CDM"."CONCEPT""#,
            check(code, 10, "2147483647", "2147483648")
        )
    );
    assert_eq!(
        hana("select concept_code::bigint from h.cdm.concept"),
        format!(
            r#"SELECT CAST({} AS BIGINT) AS "c1" FROM "CDM"."CONCEPT""#,
            check(code, 19, "9223372036854775807", "9223372036854775808")
        )
    );
    assert_eq!(
        hana("select cast(concept_code as smallint) from h.cdm.concept"),
        format!(
            r#"SELECT CAST({} AS SMALLINT) AS "c1" FROM "CDM"."CONCEPT""#,
            check(code, 5, "32767", "32768")
        )
    );
    // WebAPI's shape: the check goes inside the CASE, at each result that is not NULL.
    assert_eq!(
        hana(
            "select c.concept_id from h.cdm.concept c join h.cdm.person p \
             on cast(case when p.year_of_birth = 406 then c.concept_code else null end as int) = p.person_id"
        ),
        format!(
            r#"SELECT "c"."CONCEPT_ID" AS "c1" FROM "CDM"."CONCEPT" AS "c" INNER JOIN "CDM"."PERSON" AS "p" ON CAST(CASE WHEN "p"."YEAR_OF_BIRTH" = 406 THEN {} ELSE NULL END AS INTEGER) = "p"."PERSON_ID""#,
            check(r#""c"."CONCEPT_CODE""#, 10, "2147483647", "2147483648")
        )
    );
    // A text parameter is text too; the class of the result is an integer.
    ok_with_params(
        "select concept_id from h.cdm.concept where cast($1 as int) + 1 = concept_id",
        &[DuckDbParamType::Varchar],
    );
    for sql in [
        // Other text-like classes and other targets.
        "select cast(measurement_date as int) from h.cdm.measurement",
        "select cast(value_source_value as int) from h.cdm.measurement",
        "select cast(concept_code as tinyint) from h.cdm.concept",
        "select cast(concept_code as double) from h.cdm.concept",
        "select cast(concept_code as hugeint) from h.cdm.concept",
    ] {
        unsupported(sql);
    }
}

fn ok_with_params(sql: &str, params: &[DuckDbParamType]) -> PushdownSql {
    translate_duckdb_to_hana_with_params(sql, "h", None, &Catalog, params)
        .unwrap_or_else(|e| panic!("{sql}: {e:?}"))
}

/// `concat(…)`: NULLs skipped, integers as their text, the length checked (see "concat").
#[test]
fn concat_of_text_and_integers() {
    let code = r#"COALESCE("CONCEPT"."CONCEPT_CODE", '')"#;
    let id = r#"COALESCE(CAST("CONCEPT"."CONCEPT_ID" AS NVARCHAR(5000)), '')"#;
    let dash = "COALESCE('-', '')";
    let expected = format!(
        r#"SELECT CASE WHEN LENGTH({code}) + LENGTH({dash}) + LENGTH({id}) <= 5000 THEN {code} || {dash} || {id} ELSE CAST(CAST(CONCAT('x', {code}) AS INTEGER) AS NVARCHAR(5000)) END AS "c1" FROM "CDM"."CONCEPT""#
    );
    assert_eq!(
        hana("select concat(concept_code, '-', concept_id, null) from h.cdm.concept"),
        expected
    );
    // A concat argument is read as its arguments.
    assert_eq!(
        hana("select concat(concat(concept_code, '-'), concept_id) from h.cdm.concept"),
        expected
    );
    // Text in comparisons and GROUP BY, as any text.
    ok("select concat(concept_code, 'x') as k, count(*) from h.cdm.concept group by concat(concept_code, 'x')");
    for sql in [
        "select concat(measurement_date, 'x') from h.cdm.measurement",
        "select concat(value_as_number, 'x') from h.cdm.measurement",
        "select concat(null, null) from h.cdm.person",
        "select concat(concept_code, 'ä') from h.cdm.concept",
    ] {
        unsupported(sql);
    }
}

/// A comma list mixed with JOIN: each comma item and its joins one group (see "Joins").
#[test]
fn comma_list_mixed_with_joins() {
    assert_eq!(
        hana(
            "select p.person_id, c.concept_id from h.cdm.person p \
             join h.cdm.observation_period op on op.person_id = p.person_id, h.cdm.concept c"
        ),
        r#"SELECT "p"."PERSON_ID" AS "c1", "c"."CONCEPT_ID" AS "c2" FROM "CDM"."PERSON" AS "p" INNER JOIN "CDM"."OBSERVATION_PERIOD" AS "op" ON "op"."PERSON_ID" = "p"."PERSON_ID" CROSS JOIN "CDM"."CONCEPT" AS "c""#
    );
    assert_eq!(
        hana(
            "select p.person_id from h.cdm.concept c, h.cdm.person p \
             left join h.cdm.observation_period op on op.person_id = p.person_id"
        ),
        r#"SELECT "p"."PERSON_ID" AS "c1" FROM "CDM"."CONCEPT" AS "c" CROSS JOIN "CDM"."PERSON" AS "p" LEFT JOIN "CDM"."OBSERVATION_PERIOD" AS "op" ON "op"."PERSON_ID" = "p"."PERSON_ID""#
    );
    // Three groups; a FULL JOIN in the first.
    ok(
        "select p.person_id from h.cdm.person p full join h.cdm.observation_period op \
        on op.person_id = p.person_id, h.cdm.concept c, h.cdm.measurement m \
        join h.cdm.concept c2 on c2.concept_id = m.operator_concept_id",
    );
    for sql in [
        // A FULL JOIN after a comma extends once per row of the earlier groups on DuckDB.
        "select p.person_id from h.cdm.concept c, h.cdm.person p \
         full join h.cdm.observation_period op on op.person_id = p.person_id",
        // An ON reading an earlier group (lateral on DuckDB, an error under LEFT).
        "select p.person_id from h.cdm.concept c, h.cdm.person p \
         join h.cdm.observation_period op on op.person_id = c.concept_id",
        "select p.person_id from h.cdm.concept c, h.cdm.person p \
         left join h.cdm.observation_period op on op.person_id = c.concept_id",
    ] {
        unsupported(sql);
    }
}

/// `/` of integers by an integer, and of an integral decimal literal times an integer (see
/// "Division").
#[test]
fn guarded_division() {
    let n = r#"CAST("PERSON"."YEAR_OF_BIRTH" AS BIGINT) * 100"#;
    let d = r#""PERSON"."GENDER_CONCEPT_ID""#;
    let expected = |n: &str| {
        format!(
            r#"SELECT CASE WHEN {n} IS NULL OR {d} IS NULL THEN NULL WHEN {n} >= -9007199254740992 AND {n} <= 9007199254740992 AND {d} >= 1 AND {d} <= 9007199254740992 THEN CAST({n} AS DOUBLE) / CAST({d} AS DOUBLE) ELSE CAST(CAST(CONCAT('x', CAST({d} AS NVARCHAR(5000))) AS INTEGER) AS DOUBLE) END AS "c1" FROM "CDM"."PERSON""#
        )
    };
    assert_eq!(
        hana("select 100.0 * year_of_birth / gender_concept_id from h.cdm.person"),
        expected(n)
    );
    assert_eq!(
        hana("select year_of_birth * 100.00 / gender_concept_id from h.cdm.person"),
        expected(n)
    );
    assert_eq!(
        hana("select year_of_birth / gender_concept_id from h.cdm.person"),
        expected(r#""PERSON"."YEAR_OF_BIRTH""#)
    );
    // Any integer divisor: a negative one fails the check on HANA.
    ok("select year_of_birth / -gender_concept_id from h.cdm.person");
    // A DOUBLE times a positive integer literal, as before.
    ok("select 1000 * (1.0 * year_of_birth / person_id) from h.cdm.person");
    for sql in [
        "select 1.5 * year_of_birth / gender_concept_id from h.cdm.person",
        "select 1.0 * value_as_number / measurement_id from h.cdm.measurement",
        "select year_of_birth / value_as_number from h.cdm.person, h.cdm.measurement",
        "select 1.0 * year_of_birth from h.cdm.person",
    ] {
        unsupported(sql);
    }
}

/// A top-level `CAST(… AS DECIMAL)` (or `round` of it to at least its scale) is the `DOUBLE`:
/// trex's outer cast is DuckDB's (see "Decimal output columns").
#[test]
fn decimal_output_columns() {
    let quotient = hana("select 1.0 * year_of_birth / gender_concept_id from h.cdm.person");
    for sql in [
        "select round(cast(1.0 * year_of_birth / gender_concept_id as numeric), 5) from h.cdm.person",
        "select round(cast(1.0 * year_of_birth / gender_concept_id as numeric), 3) from h.cdm.person",
        "select cast(1.0 * year_of_birth / gender_concept_id as decimal(10, 2)) from h.cdm.person",
    ] {
        assert_eq!(hana(sql), quotient, "{sql}");
    }
    ok("select cast(year_of_birth as decimal(10, 0)) from h.cdm.person");
    for sql in [
        // Rounded to fewer digits than the scale, not an output column, ordered, DISTINCT.
        "select round(cast(year_of_birth as numeric), 2) from h.cdm.person",
        "select round(cast(year_of_birth as decimal(10, 2)), 1) from h.cdm.person",
        "with t as (select cast(year_of_birth as numeric) as x from h.cdm.person) select x from t",
        "select cast(year_of_birth as numeric) as x from h.cdm.person order by x",
        "select distinct cast(year_of_birth as numeric) from h.cdm.person",
        "select person_id from h.cdm.person where cast(year_of_birth as numeric) > 1",
        "select cast(concept_code as numeric) from h.cdm.concept",
    ] {
        unsupported(sql);
    }
}

/// A text `ORDER BY` key, and `lower` of text, only where the text is printable ASCII (see
/// "Text order" and "Case mapping").
#[test]
fn ascii_checked_text() {
    let code = r#""CONCEPT"."CONCEPT_CODE""#;
    let checked = |value: &str| {
        format!(
            "CASE WHEN {code} LIKE_REGEXPR '^[ -~]*\\z' THEN {value} WHEN {code} IS NOT NULL THEN CAST(CAST(CONCAT('x', {code}) AS INTEGER) AS NVARCHAR(5000)) END"
        )
    };
    assert_eq!(
        hana("select concept_id from h.cdm.concept order by concept_code desc"),
        format!(
            r#"SELECT "CONCEPT"."CONCEPT_ID" AS "c1" FROM "CDM"."CONCEPT" ORDER BY {} DESC NULLS LAST"#,
            checked(code)
        )
    );
    assert_eq!(
        hana("select concept_id from h.cdm.concept where lower(concept_code) = 'condition type'"),
        format!(
            r#"SELECT "CONCEPT"."CONCEPT_ID" AS "c1" FROM "CDM"."CONCEPT" WHERE {} = 'condition type'"#,
            checked(&format!("LOWER({code})"))
        )
    );
    for sql in [
        "select lower(concept_code) from h.cdm.concept",
        "select concept_id from h.cdm.concept order by lower(concept_code)",
        "select concept_id from h.cdm.concept where lower(concept_code) in ('a', 'b')",
        "select concept_id from h.cdm.concept where lower(cast(concept_id as varchar)) = '1'",
        "select concept_id from h.cdm.concept where concept_code = lower('A')",
        "select rank() over (order by concept_code) from h.cdm.concept",
    ] {
        ok(sql);
    }
    ok_with_params(
        "select concept_id from h.cdm.concept where lower(concept_code) = lower($1)",
        &[DuckDbParamType::Varchar],
    );
    for sql in [
        // min and max of text, and text of a HANA temporal column, stay declined.
        "select min(concept_code) from h.cdm.concept",
        "select lower(measurement_date) from h.cdm.measurement",
        "select upper(concept_code) from h.cdm.concept",
    ] {
        unsupported(sql);
    }
}
