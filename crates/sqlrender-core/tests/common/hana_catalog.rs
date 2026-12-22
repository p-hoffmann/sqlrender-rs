//! The HANA catalog of the DuckDB → HANA tests, as a [`HanaCatalog`] (trex's entry points) and
//! as an engine [`engine::Catalog`] (`translate_between`). Included with
//! `#[path = "common/hana_catalog.rs"] mod hana_catalog;`, never through `mod common;`, which
//! needs the `sqlrender` feature.

use sqlrender_core::{engine, HanaCatalog, HanaColumn, HanaTable};

/// Schema `CDM` with `PERSON(PERSON_ID, GENDER_CONCEPT_ID, YEAR_OF_BIRTH)`,
/// `OBSERVATION_PERIOD(PERSON_ID, OBSERVATION_PERIOD_ID, OBSERVATION_PERIOD_START_DATE)`,
/// `CONCEPT(CONCEPT_ID, CONCEPT_CODE, IS_STANDARD)` and `MEASUREMENT` (a column of each other
/// HANA type), found ignoring case.
pub struct Catalog;

/// The schema `name` binds to.
fn schema(name: &str) -> Option<String> {
    name.eq_ignore_ascii_case("cdm").then(|| "CDM".to_string())
}

/// Column names and HANA types.
type Columns = &'static [(&'static str, &'static str)];

/// The table `name` of `schema` binds to: its HANA name and its columns with their HANA types.
fn table(schema: &str, name: &str) -> Option<(String, Columns)> {
    if schema != "CDM" {
        return None;
    }
    let columns: Columns = if name.eq_ignore_ascii_case("person") {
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
    Some((name.to_ascii_uppercase(), columns))
}

impl HanaCatalog for Catalog {
    fn schema(&self, name: &str) -> Option<String> {
        schema(name)
    }

    fn table(&self, schema: &str, name: &str) -> Option<HanaTable> {
        let (name, columns) = table(schema, name)?;
        Some(HanaTable {
            name,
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

impl engine::Catalog for Catalog {
    fn schema(&self, name: &str) -> Option<String> {
        schema(name)
    }

    fn table(&self, schema: &str, name: &str) -> Option<engine::Table> {
        let (name, columns) = table(schema, name)?;
        Some(engine::Table {
            name,
            columns: columns
                .iter()
                .map(|(name, data_type)| engine::Column {
                    name: name.to_string(),
                    target_type: data_type.to_string(),
                    source_type: None,
                })
                .collect(),
        })
    }
}
