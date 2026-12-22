//! WebAPI's Data Sources reports (`cdmresults`, Atlas's Data Characterization pages and their
//! concept drilldowns) pushed down to HANA.
//!
//! `fixtures/webapi_cdmresults` holds every report statement as trex's DuckDB receives it from
//! WebAPI over a trexdb source: rendered and translated as WebAPI does
//! (`tools/webapi/render_cdmresults.py`, the HANA database attached as catalog `h`, results in
//! schema `RESULTSDEID`, vocabulary in `CDMDEID`, the drilldown's concept id the parameter `$1`,
//! an `INTEGER`). [`Catalog`] gives the tables their HANA types: the Achilles tables and
//! `CONCEPT_HIERARCHY` as WebAPI's and Achilles' DDL create them, `CONCEPT` as the CDM's.
//!
//! `fixtures/webapi_cdmresults/snapshot.txt` pins the outcome of each statement: the HANA
//! statement, or the construct it declines at. Re-bless with `SNAPSHOT_BLESS=1` and review the
//! diff. The drilldowns (`*__drilldown__*`) must all translate: a declined drilldown streams
//! `CONCEPT` from HANA into DuckDB for every concept a user opens.

mod common;
use sqlrender_core::{
    translate_duckdb_to_hana_with_params, DuckDbParamType, HanaCatalog, HanaColumn, HanaTable,
};
use std::fmt::Write as _;

struct Catalog;

fn columns(spec: &[(&str, &str)]) -> Vec<HanaColumn> {
    spec.iter()
        .map(|(name, data_type)| HanaColumn {
            name: name.to_string(),
            data_type: data_type.to_string(),
        })
        .collect()
}

const STRATA: [(&str, &str); 7] = [
    ("ANALYSIS_ID", "INTEGER"),
    ("STRATUM_1", "NVARCHAR"),
    ("STRATUM_2", "NVARCHAR"),
    ("STRATUM_3", "NVARCHAR"),
    ("STRATUM_4", "NVARCHAR"),
    ("STRATUM_5", "NVARCHAR"),
    ("COUNT_VALUE", "BIGINT"),
];

impl HanaCatalog for Catalog {
    fn schema(&self, name: &str) -> Option<String> {
        ["RESULTSDEID", "CDMDEID"]
            .into_iter()
            .find(|s| s.eq_ignore_ascii_case(name))
            .map(str::to_string)
    }

    fn table(&self, schema: &str, name: &str) -> Option<HanaTable> {
        let name = name.to_ascii_uppercase();
        let columns = match (schema, name.as_str()) {
            ("RESULTSDEID", "ACHILLES_RESULTS") => columns(&STRATA),
            ("RESULTSDEID", "ACHILLES_RESULTS_DIST") => {
                let mut c = columns(&STRATA);
                c.extend(columns(&[
                    ("MIN_VALUE", "DOUBLE"),
                    ("MAX_VALUE", "DOUBLE"),
                    ("AVG_VALUE", "DOUBLE"),
                    ("STDEV_VALUE", "DOUBLE"),
                    ("MEDIAN_VALUE", "DOUBLE"),
                    ("P10_VALUE", "DOUBLE"),
                    ("P25_VALUE", "DOUBLE"),
                    ("P75_VALUE", "DOUBLE"),
                    ("P90_VALUE", "DOUBLE"),
                ]));
                c
            }
            ("RESULTSDEID", "ACHILLES_ANALYSIS") => columns(&[
                ("ANALYSIS_ID", "INTEGER"),
                ("ANALYSIS_NAME", "NVARCHAR"),
                ("STRATUM_1_NAME", "NVARCHAR"),
                ("STRATUM_2_NAME", "NVARCHAR"),
                ("STRATUM_3_NAME", "NVARCHAR"),
                ("STRATUM_4_NAME", "NVARCHAR"),
                ("STRATUM_5_NAME", "NVARCHAR"),
                ("IS_DEFAULT", "INTEGER"),
                ("CATEGORY", "NVARCHAR"),
            ]),
            ("RESULTSDEID", "CONCEPT_HIERARCHY") => columns(&[
                ("CONCEPT_ID", "INTEGER"),
                ("CONCEPT_NAME", "NVARCHAR"),
                ("TREEMAP", "NVARCHAR"),
                ("CONCEPT_HIERARCHY_TYPE", "NVARCHAR"),
                ("LEVEL1_CONCEPT_NAME", "NVARCHAR"),
                ("LEVEL2_CONCEPT_NAME", "NVARCHAR"),
                ("LEVEL3_CONCEPT_NAME", "NVARCHAR"),
                ("LEVEL4_CONCEPT_NAME", "NVARCHAR"),
            ]),
            ("CDMDEID", "CONCEPT") => columns(&[
                ("CONCEPT_ID", "INTEGER"),
                ("CONCEPT_NAME", "NVARCHAR"),
                ("DOMAIN_ID", "NVARCHAR"),
                ("VOCABULARY_ID", "NVARCHAR"),
                ("CONCEPT_CLASS_ID", "NVARCHAR"),
                ("STANDARD_CONCEPT", "NVARCHAR"),
                ("CONCEPT_CODE", "NVARCHAR"),
                ("VALID_START_DATE", "DATE"),
                ("VALID_END_DATE", "DATE"),
                ("INVALID_REASON", "NVARCHAR"),
            ]),
            _ => return None,
        };
        Some(HanaTable { name, columns })
    }
}

fn corpus_dir() -> std::path::PathBuf {
    common::fixtures_dir().join("webapi_cdmresults")
}

/// Every report statement, by file name, in name order.
fn statements() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = std::fs::read_dir(corpus_dir())
        .expect("fixtures/webapi_cdmresults")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "sql"))
        .map(|p| {
            let sql = std::fs::read_to_string(&p).unwrap();
            let name = p.file_stem().unwrap().to_string_lossy().into_owned();
            (name, sql)
        })
        .collect();
    out.sort();
    out
}

/// The outcome of every statement, as `snapshot.txt` pins it.
fn outcomes() -> Vec<(String, Result<String, String>)> {
    statements()
        .into_iter()
        .map(|(name, sql)| {
            let outcome = translate_duckdb_to_hana_with_params(
                &sql,
                "h",
                None,
                &Catalog,
                &[DuckDbParamType::Integer],
            )
            .map(|p| format!("{}\ncolumns={} binds={:?}", p.sql, p.columns, p.binds))
            .map_err(|e| e.to_string());
            (name, outcome)
        })
        .collect()
}

#[test]
fn webapi_cdmresults_snapshot() {
    let mut text = String::new();
    for (name, outcome) in outcomes() {
        writeln!(text, "== {name}").unwrap();
        match outcome {
            Ok(sql) => writeln!(text, "{sql}").unwrap(),
            Err(e) => writeln!(text, "error: {e}").unwrap(),
        }
    }
    let path = corpus_dir().join("snapshot.txt");
    if std::env::var_os("SNAPSHOT_BLESS").is_some() {
        std::fs::write(&path, &text).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_else(|_| {
        panic!("{path:?} is missing: bless it with SNAPSHOT_BLESS=1 and review the file")
    });
    if text != expected {
        let first = text
            .split("\n== ")
            .zip(expected.split("\n== "))
            .find(|(a, b)| a != b)
            .map(|(a, _)| a.lines().next().unwrap_or("").to_string())
            .unwrap_or_else(|| "(statements added or removed)".to_string());
        panic!(
            "the translations differ from {path:?}; first differing statement: {first}; \
             re-bless with SNAPSHOT_BLESS=1 if intended"
        );
    }
}

/// Every concept drilldown translates: these run each time a user opens a concept.
#[test]
fn webapi_cdmresults_drilldowns_translate() {
    let declined: Vec<String> = outcomes()
        .into_iter()
        .filter(|(name, _)| name.contains("__drilldown__"))
        .filter_map(|(name, outcome)| outcome.err().map(|e| format!("{name}: {e}")))
        .collect();
    assert!(
        declined.is_empty(),
        "declined drilldowns:\n{}",
        declined.join("\n")
    );
}
