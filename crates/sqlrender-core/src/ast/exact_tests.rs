//! Tests of the Exact walker (`ast::exact`) on the DuckDB → HANA probes. Outside the walker's
//! directory: they name the engines, which the walker never does (`tests/structure.rs`).

use crate::{
    translate_duckdb_to_hana_with_params, DuckDbParamType, HanaCatalog, HanaColumn, HanaTable,
    TranslateError,
};
use std::path::PathBuf;

/// The DuckDB catalog alias the probes use.
const ALIAS: &str = "h";
/// The HANA schema of the seeded tables.
const SCHEMA: &str = "PROBE";

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/duckdb_to_hana")
        .join(name)
}

/// The seeded tables as HANA's catalog names them: unquoted names in upper case, each column
/// of the HANA type its `CREATE TABLE` gives (`NVARCHAR` for any `VARCHAR`, `DECIMAL` for any
/// decimal), found ignoring case as DuckDB names them.
struct Seeded {
    tables: Vec<HanaTable>,
}

impl HanaCatalog for Seeded {
    fn schema(&self, name: &str) -> Option<String> {
        name.eq_ignore_ascii_case(SCHEMA)
            .then(|| SCHEMA.to_string())
    }

    fn table(&self, schema: &str, name: &str) -> Option<HanaTable> {
        if schema != SCHEMA {
            return None;
        }
        let mut found = self
            .tables
            .iter()
            .filter(|t| t.name.eq_ignore_ascii_case(name));
        match (found.next(), found.next()) {
            (Some(t), None) => Some(t.clone()),
            _ => None,
        }
    }
}

/// A seed name as HANA's catalog spells it: a quoted one as written, else in upper case.
fn spelled(name: &str) -> String {
    match name.strip_prefix('"').and_then(|n| n.strip_suffix('"')) {
        Some(quoted) => quoted.replace("\"\"", "\""),
        None => name.to_ascii_uppercase(),
    }
}

/// `s` split at the commas outside parentheses.
fn top_level(s: &str) -> Vec<&str> {
    let (mut depth, mut start, mut out) = (0usize, 0, Vec::new());
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

fn seeded() -> Seeded {
    let path = fixture("seed.sql");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let code: String = text
        .lines()
        .filter(|l| !l.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut tables = Vec::new();
    for statement in code.split(';').map(str::trim) {
        let upper = statement.to_ascii_uppercase();
        let rest = if upper.starts_with("CREATE COLUMN TABLE ") {
            &statement["CREATE COLUMN TABLE ".len()..]
        } else if upper.starts_with("CREATE TABLE ") {
            &statement["CREATE TABLE ".len()..]
        } else {
            continue;
        };
        let (Some(open), Some(close)) = (rest.find('('), rest.rfind(')')) else {
            panic!("seed: no column list in {statement}");
        };
        let columns = top_level(&rest[open + 1..close])
            .into_iter()
            .map(|def| {
                let mut words = def.split_whitespace();
                let name = words.next().unwrap_or_else(|| panic!("seed: {def}"));
                let data_type = words.next().unwrap_or_else(|| panic!("seed: {def}"));
                let base = data_type
                    .split('(')
                    .next()
                    .unwrap_or(data_type)
                    .to_ascii_uppercase();
                let data_type = match base.as_str() {
                    "VARCHAR" | "NVARCHAR" => "NVARCHAR".to_string(),
                    "SMALLDECIMAL" | "DECIMAL" => "DECIMAL".to_string(),
                    _ => base,
                };
                HanaColumn {
                    name: spelled(name),
                    data_type,
                }
            })
            .collect();
        tables.push(HanaTable {
            name: spelled(rest[..open].trim()),
            columns,
        });
    }
    assert!(!tables.is_empty(), "seed: no CREATE TABLE");
    Seeded { tables }
}

/// Every probe that declines still declines with its message: the walker asks the pair's
/// rules now, and its messages stay the legacy ones.
#[test]
fn decline_messages_unchanged() {
    let catalog = seeded();
    let path = fixture("probes.jsonl");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let mut checked = 0;
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let probe: serde_json::Value = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("probes.jsonl line {}: {e}", i + 1));
        let Some(declines) = probe["declines"].as_str() else {
            continue;
        };
        let id = probe["id"].as_str().unwrap_or("?");
        let sql = probe["sql"].as_str().expect("a probe has SQL");
        // The parameters' types only: their values never reach the translation.
        let types: Vec<DuckDbParamType> = probe["params"]
            .as_array()
            .map(|ps| {
                ps.iter()
                    .map(|p| DuckDbParamType::from_duckdb(p["type"].as_str().unwrap_or("")))
                    .collect()
            })
            .unwrap_or_default();
        match translate_duckdb_to_hana_with_params(sql, ALIAS, None, &catalog, &types) {
            Err(TranslateError::Unsupported { construct, .. }) => assert!(
                construct.contains(declines),
                "probe {id}: declined with {construct:?}, not {declines:?}"
            ),
            Err(e) => panic!("probe {id}: {e}, not declined with {declines:?}"),
            Ok(_) => panic!("probe {id}: translated, not declined with {declines:?}"),
        }
        checked += 1;
    }
    assert!(checked > 0, "no probe declines");
}

mod pair_rules {
    use super::super::build::{both, int, FLOAT64};
    use super::super::expr::{average, quotient, Average};
    use crate::engine::rules::{pair, Pair};
    use crate::engine::types::{views, NType, Operand, Typed};
    use crate::engine::Engine;

    fn of(from: Engine, to: Engine) -> Pair {
        pair(from, to, &views::TREX_HANA_SCAN).expect("both have semantics")
    }

    /// A HANA `TINYINT` as DuckDB sees it through the view (a `SMALLINT`).
    fn tinyint() -> Operand {
        Operand::Typed(Typed {
            src: int(16),
            dst: NType::Int {
                bits: 8,
                signed: false,
            },
            cast_dst: None,
        })
    }

    /// `/` of integers follows the engines' `int_div` facts: DuckDB → HANA by a positive
    /// literal casts as DuckDB divides (a `DOUBLE`); HANA's integer division is unverified, so
    /// HANA → DuckDB declines; DuckDB → DuckDB agrees as written.
    #[test]
    fn integer_division_follows_the_facts() {
        let i = both(int(32));
        let duckdb_hana = of(Engine::DuckDb, Engine::Hana);
        assert_eq!(quotient(&duckdb_hana, &i, &i, true), Ok(both(FLOAT64)));
        assert_eq!(
            quotient(&duckdb_hana, &tinyint(), &i, true),
            Ok(both(FLOAT64))
        );
        assert_eq!(
            quotient(&duckdb_hana, &i, &i, false),
            Err(duckdb_hana.divide_message())
        );
        let hana_duckdb = of(Engine::Hana, Engine::DuckDb);
        let declined = quotient(&hana_duckdb, &i, &i, true).expect_err("unverified");
        assert!(
            declined.contains("divide integers differently"),
            "{declined}"
        );
        let duckdb_duckdb = of(Engine::DuckDb, Engine::DuckDb);
        assert_eq!(quotient(&duckdb_duckdb, &i, &i, false), Ok(both(FLOAT64)));
        assert_eq!(
            quotient(&duckdb_duckdb, &both(FLOAT64), &i, false),
            Ok(both(FLOAT64))
        );
    }

    /// `avg` of an integer follows the engines' `avg_int` facts: DuckDB → HANA as DuckDB
    /// averages (sum over count); HANA's average is unverified, so HANA → DuckDB declines;
    /// DuckDB → DuckDB as written.
    #[test]
    fn integer_average_follows_the_facts() {
        let i = both(int(32));
        assert_eq!(
            average(&of(Engine::DuckDb, Engine::Hana), &i),
            Some(Average::SumOverCount)
        );
        assert_eq!(average(&of(Engine::Hana, Engine::DuckDb), &i), None);
        assert_eq!(
            average(&of(Engine::DuckDb, Engine::DuckDb), &i),
            Some(Average::AsWritten(both(FLOAT64)))
        );
        assert_eq!(average(&of(Engine::DuckDb, Engine::Hana), &tinyint()), None);
    }
}
