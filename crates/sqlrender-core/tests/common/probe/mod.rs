//! The differential probe harness over `fixtures/probes`: probes in an engine-neutral format
//! ([`format`]), run on each engine pair of `pairs.toml` by an [`Executor`] per engine, whose
//! values compare in one normal form ([`cells`]). [`runner`] runs them and gates the outcomes
//! against each pair's expectations.
//!
//! An executor is seeded from `fixtures/probes/seed/<slug>.sql` ([`seed_for`]) and names the
//! seeded tables its own way ([`Executor::names`]). [`connect`] gives the executors this run may
//! use: DuckDB always (in-process), any other engine only if `PROBE_ENGINES` (a comma list of
//! slugs, default `duckdb`) names it; an engine not named prints a `skipped <slug>: …` line and
//! is `None`, an engine named without its connection variable panics.
//!
//! Neither a connection URL (it holds a password) nor a parameter value appears in a message:
//! an error of a statement run with bound values shows its kind only ([`cells::withheld`]), and
//! [`Bound`]'s `Debug` shows a type and a text's length.

pub mod cells;
pub mod exec_duckdb;
pub mod exec_hana;
pub mod exec_mssql;
pub mod exec_oracle;
pub mod exec_postgres;
pub mod format;
pub mod runner;

use cells::Cell;
use format::{engine_by_slug, fixture, ParamType, ProbeParam, Topology};
use sqlrender_core::engine::Engine;

/// A table of an executor's catalog. The same fields as `sqlrender_core::engine::Table` (PR 4)
/// apart from `source_type`; it becomes that type once PR 4 is in the base. Names and type names
/// are the engine's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub name: String,
    /// In declared order.
    pub columns: Vec<Column>,
}

/// A column of a [`Table`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    /// The engine's name of the column's type (HANA: `DATA_TYPE_NAME`; DuckDB and PostgreSQL:
    /// `information_schema.columns.data_type`).
    pub target_type: String,
}

/// A result: its columns (name, the type name the engine's driver reports for a result column:
/// DuckDB `DESCRIBE`'s, HANA hdbconnect's `TypeId` name such as `DAYDATE` — not the catalog's
/// `DATA_TYPE_NAME` of [`Column::target_type`], PostgreSQL the postgres crate's `Type` name such
/// as `int4`) and its rows, each value in its executor's
/// natural [`Cell`] form (see [`cells`]). Rows may hold values that echo a parameter: a report
/// must withhold them for a probe with parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct Rows {
    pub columns: Vec<(String, String)>,
    pub rows: Vec<Vec<Cell>>,
}

/// A value bound to a statement's parameter, with the parameter's type. Its `Debug` shows the
/// type and a text's length, never the value.
#[derive(Clone, PartialEq)]
pub enum Bound {
    Null(ParamType),
    Text(String),
    Integer(ParamType, i128),
    Float(f64),
}

impl std::fmt::Debug for Bound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Bound::Null(t) => write!(f, "Null({})", t.name()),
            Bound::Text(s) => write!(f, "Text(<{} bytes>)", s.len()),
            Bound::Integer(t, _) => write!(f, "Integer({}, <redacted>)", t.name()),
            Bound::Float(_) => f.write_str("Float(<redacted>)"),
        }
    }
}

impl Bound {
    /// A probe parameter's value. Errors name the type only.
    pub fn of(param: &ProbeParam) -> Result<Bound, String> {
        use serde_json::Value as J;
        let t = param.param_type;
        let bad = || format!("a {} parameter whose value is not one", t.name());
        Ok(match (&param.value, t) {
            (J::Null, _) => Bound::Null(t),
            (J::String(s), ParamType::Varchar) => Bound::Text(s.clone()),
            (J::Number(n), ParamType::Float64) => Bound::Float(n.as_f64().ok_or_else(bad)?),
            (J::Number(n), _) if t != ParamType::Varchar => {
                let n = match (n.as_i64(), n.as_u64()) {
                    (Some(i), _) => i128::from(i),
                    (None, Some(u)) => i128::from(u),
                    _ => return Err(bad()),
                };
                Bound::Integer(t, n)
            }
            _ => return Err(bad()),
        })
    }

    /// The parameter's type.
    pub fn param_type(&self) -> ParamType {
        match self {
            Bound::Null(t) | Bound::Integer(t, _) => *t,
            Bound::Text(_) => ParamType::Varchar,
            Bound::Float(_) => ParamType::Float64,
        }
    }
}

/// One engine the probes run on.
pub trait Executor {
    fn engine(&self) -> Engine;

    /// Creates the seeded tables from `statements` ([`seed_for`]): the schema (`probe`, HANA
    /// `PROBE`) is dropped first, so seeding again in one run starts over.
    fn seed(&mut self, statements: &[String]) -> Result<(), String>;

    /// The parts this executor names the seeded table `table` of the neutral `schema` (`probe`)
    /// by: DuckDB `["probe", t]` (`["h", "probe", t]` once [`Executor::source_view`] has set up
    /// trex's topology), HANA `["PROBE", T]` (an unquoted, lower-case name in upper case),
    /// PostgreSQL and SQL Server `["probe", t]`.
    fn names(&self, schema: &str, table: &str) -> Vec<String>;

    /// The tables of the engine's `schema` (as [`Executor::names`] spells it), with the engine's
    /// own names and type names.
    fn catalog(&self, schema: &str) -> Vec<Table>;

    /// Runs `sql` with `binds` bound to its parameters in order. An error of a statement run
    /// with bound values shows its kind only ([`cells::withheld`]).
    fn query(&mut self, sql: &str, binds: &[Bound]) -> Result<Rows, String>;

    /// Makes the seeded tables readable as `topology` has this engine read `target`'s: nothing
    /// for [`Topology::Native`]; for [`Topology::TrexHanaScan`] (DuckDB only), tables
    /// `h.probe.<t>` holding the seeded tables as trex's hana scan shows them.
    fn source_view(&mut self, topology: Topology, target: &dyn Executor) -> Result<(), String>;
}

/// `PROBE_ENGINES`: the engines (slugs) a run may use besides DuckDB. Default `duckdb`.
pub fn probe_engines() -> Vec<Engine> {
    let list = std::env::var("PROBE_ENGINES").unwrap_or_else(|_| "duckdb".to_string());
    list.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| engine_by_slug(s).unwrap_or_else(|e| panic!("PROBE_ENGINES: {e}")))
        .collect()
}

/// Whether the environment variable `name` is set (its value is never shown).
fn set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

/// An executor for `engine`, not yet seeded: DuckDB always; another engine only if
/// `PROBE_ENGINES` names it (else prints `skipped <slug>: not in PROBE_ENGINES` and returns
/// `None`). An engine named there must have its connection variable set (HANA `HANA_TEST_URL`,
/// PostgreSQL `PG_URL`, SQL Server `MSSQL_URL`; Oracle `ORACLE_URL` once its executor exists):
/// a missing one, or an engine without an executor, panics, so a requested engine never passes
/// by being skipped. Panics too if the connection fails (without the URL). A live
/// engine's executor holds that engine for the test process while it lives, so tests running in
/// parallel do not seed the same schema at once; connect once and reuse it (a second `connect`
/// of the same engine on the same thread while the first lives blocks).
pub fn connect(engine: Engine) -> Option<Box<dyn Executor>> {
    if engine == Engine::DuckDb {
        let duck = exec_duckdb::DuckDb::open().unwrap_or_else(|e| panic!("DuckDB: {e}"));
        return Some(Box::new(duck));
    }
    let slug = engine.slug();
    if !probe_engines().contains(&engine) {
        println!("skipped {slug}: not in PROBE_ENGINES");
        return None;
    }
    let var = match engine {
        Engine::Hana => "HANA_TEST_URL",
        Engine::PostgreSql => "PG_URL",
        Engine::SqlServer => "MSSQL_URL",
        Engine::Oracle => "ORACLE_URL",
        _ => panic!("PROBE_ENGINES names {slug}, which has no probe executor"),
    };
    // Named in PROBE_ENGINES: a missing connection fails, never skips (the value is not shown).
    assert!(set(var), "PROBE_ENGINES names {slug}, but {var} is not set");
    match engine {
        Engine::Hana => Some(Box::new(exec_hana::Hana::connect())),
        Engine::PostgreSql => Some(Box::new(exec_postgres::Postgres::connect())),
        Engine::SqlServer => Some(Box::new(exec_mssql::SqlServer::connect())),
        Engine::Oracle => Some(Box::new(exec_oracle::Oracle::connect())),
        _ => panic!("PROBE_ENGINES names {slug}, which has no probe executor yet"),
    }
}

/// The statements of `fixtures/probes/seed/<slug>.sql`: `--` comment lines dropped (as the old
/// loader did; a string literal may hold a newline), then split at each `;` that ends a line.
/// Panics if the file is missing.
pub fn seed_for(engine: Engine) -> Vec<String> {
    let path = fixture(&format!("seed/{}.sql", engine.slug()));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    seed_statements(&text)
}

/// A seed text's statements (see [`seed_for`]).
pub fn seed_statements(text: &str) -> Vec<String> {
    let mut code: String = text
        .lines()
        .filter(|l| !l.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n");
    code.push('\n');
    code.split(";\n")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// A table name as the neutral SQL writes it after `probe.`: bare if lower-case ASCII (every
/// engine then finds it as seeded), else quoted.
pub fn neutral_identifier(name: &str) -> String {
    let plain = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if plain {
        name.to_string()
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}
