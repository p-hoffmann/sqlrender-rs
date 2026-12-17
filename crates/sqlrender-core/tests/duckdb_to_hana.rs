//! DuckDB → HANA pushdown: statement kinds, names resolved through the HANA catalog, and
//! positional output columns.

use sqlrender_core::{
    translate_duckdb_to_hana, HanaCatalog, HanaColumn, HanaTable, PushdownSql, TranslateError,
};

/// Schema `CDM` with `PERSON(PERSON_ID, GENDER_CONCEPT_ID, YEAR_OF_BIRTH)`,
/// `OBSERVATION_PERIOD(PERSON_ID, OBSERVATION_PERIOD_ID, OBSERVATION_PERIOD_START_DATE)` and
/// `CONCEPT(CONCEPT_ID, CONCEPT_CODE, IS_STANDARD)`, found ignoring case.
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
    // A select-list alias: DuckDB orders by it, not by the column of that name.
    unsupported("select year_of_birth as person_id from h.cdm.person order by person_id");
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
fn parameters_are_unsupported() {
    unsupported("select person_id from h.cdm.person where person_id = ?");
    unsupported("select person_id from h.cdm.person where person_id = $1");
}

#[test]
fn functions_and_other_clauses_are_unsupported_for_now() {
    for sql in [
        "select count(*) from h.cdm.person",
        "select distinct person_id from h.cdm.person",
        "select person_id from h.cdm.person limit 1",
        "select person_id from h.cdm.person where person_id + 1 = 2",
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
            and concept_code <> null and is_standard"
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
fn bare_literals_in_the_select_list_are_unsupported() {
    for sql in [
        "select 1 from h.cdm.person",
        "select null from h.cdm.person",
        "select 'a' as a from h.cdm.person",
        "select person_id, 1.5 from h.cdm.person",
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
