//! The engine-neutral probe format, `fixtures/probes`:
//!
//! - `probes.jsonl`: one [`Probe`] per line. Its `sql` is written in the SQL of its `dialect`
//!   (`duckdb` unless it says otherwise) and names the seeded tables `probe.<table>`; [`qualify`]
//!   rewrites those names into an executor's. `sql_by` holds an engine's own text where the
//!   written or translated one is wrong for it ([`text_for`]).
//! - `pairs.toml`: the engine pairs the probes run on ([`PairConfig`], [`pairs`]), and per
//!   engine the seeded tables its seed leaves out (`[skip_tables]`, [`skip_tables`]).
//! - `expect/<from>-<to>.toml`: what a pair does with the probes that do not agree
//!   ([`Expectations`], [`expectations`]). A probe not listed there agrees.
//! - `seed/<engine>.sql`: the seeded tables, one file per engine.
//!
//! Engines are named by [`Engine::slug`] everywhere (file names, `dialect`, `sql_by`, pairs).
//! A parameter's value never appears in a message of this module: only its type.

use polyglot_sql::expressions::{Identifier, TableRef};
use polyglot_sql::traversal::ExpressionWalk;
use polyglot_sql::{
    Dialect, DialectType, Expression, TokenType, TranspileOptions, UnsupportedLevel,
};
use serde::Deserialize;
use sqlrender_core::engine::{Engine, Mode};
use sqlrender_core::DuckDbParamType;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// The schema the probes name their tables in: `probe.<table>`.
pub const SCHEMA: &str = "probe";

/// `fixtures/probes/<name>`.
pub fn fixture(name: &str) -> PathBuf {
    super::super::fixtures_dir().join("probes").join(name)
}

fn read(name: &str) -> String {
    let path = fixture(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"))
}

/// The engine whose [`Engine::slug`] is `slug`.
pub fn engine_by_slug(slug: &str) -> Result<Engine, String> {
    Engine::ALL
        .into_iter()
        .find(|e| e.slug() == slug)
        .ok_or_else(|| {
            let slugs: Vec<&str> = Engine::ALL.iter().map(|e| e.slug()).collect();
            format!("unknown engine {slug:?} (engines: {})", slugs.join(", "))
        })
}

// ---------------------------------------------------------------------------------------------
// Probes

/// One probe: a query whose result must be the same on both engines of a pair.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Probe {
    pub id: String,
    /// The query, in the SQL of `dialect`; tables as `probe.<table>`.
    pub sql: String,
    /// The engine (slug) whose SQL `sql` is.
    #[serde(default = "duckdb")]
    pub dialect: String,
    /// Per engine (slug), the text to run where `sql` or its translation is wrong for it.
    #[serde(default)]
    pub sql_by: BTreeMap<String, String>,
    /// The parameters `$1` … (`?` … once translated).
    #[serde(default)]
    pub params: Vec<ProbeParam>,
    /// The probe's `ORDER BY` determines the order of every row: compare row sequences.
    #[serde(default)]
    pub ordered: bool,
    /// The translation has a top-level `ORDER BY` that leaves ties: compare as a multiset
    /// anyway (`note` gives the reason).
    #[serde(default)]
    pub ties: bool,
    /// Compare floating-point values to 13 significant digits instead of bit for bit (`note`
    /// gives the reason).
    #[serde(default)]
    pub approx: bool,
    /// Whether the result has rows.
    #[serde(default)]
    pub rows: Emptiness,
    /// Why the probe is as it is.
    #[serde(default)]
    pub note: Option<String>,
}

fn duckdb() -> String {
    Engine::DuckDb.slug().to_string()
}

impl Probe {
    /// The parameters by type, for messages (never their values).
    pub fn param_types(&self) -> String {
        let types: Vec<&str> = self.params.iter().map(|p| p.param_type.name()).collect();
        types.join(", ")
    }

    /// The checks a probe must pass beyond its syntax.
    fn check(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("a probe without an id".to_string());
        }
        engine_by_slug(&self.dialect)?;
        for slug in self.sql_by.keys() {
            engine_by_slug(slug)?;
        }
        if self.approx && self.note.is_none() {
            return Err("`approx` needs a `note` saying why".to_string());
        }
        if self.ties && self.note.is_none() {
            return Err("`ties` needs a `note` saying why".to_string());
        }
        for (i, param) in self.params.iter().enumerate() {
            param
                .check()
                .map_err(|e| format!("parameter ${}: {e}", i + 1))?;
        }
        Ok(())
    }
}

/// One line of `probes.jsonl`, checked.
pub fn parse_probe(line: &str) -> Result<Probe, String> {
    let probe: Probe = serde_json::from_str(line).map_err(|e| e.to_string())?;
    probe.check().map_err(|e| format!("{}: {e}", probe.id))?;
    Ok(probe)
}

/// The probes of `fixtures/probes/probes.jsonl`, in file order. Panics on a malformed line or
/// an id used twice.
pub fn probes() -> Vec<Probe> {
    let text = read("probes.jsonl");
    let probes: Vec<Probe> = text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
        .map(|(i, l)| parse_probe(l).unwrap_or_else(|e| panic!("probes.jsonl line {}: {e}", i + 1)))
        .collect();
    let mut seen = BTreeSet::new();
    for p in &probes {
        assert!(seen.insert(p.id.as_str()), "probe id {} used twice", p.id);
    }
    probes
}

/// A parameter's type, by its neutral name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ParamType {
    Varchar,
    Int8,
    Int16,
    Int32,
    Int64,
    Int128,
    Float64,
}

impl ParamType {
    pub const ALL: [ParamType; 7] = [
        ParamType::Varchar,
        ParamType::Int8,
        ParamType::Int16,
        ParamType::Int32,
        ParamType::Int64,
        ParamType::Int128,
        ParamType::Float64,
    ];

    /// The neutral name, as `probes.jsonl` writes it.
    pub fn name(self) -> &'static str {
        match self {
            ParamType::Varchar => "varchar",
            ParamType::Int8 => "int8",
            ParamType::Int16 => "int16",
            ParamType::Int32 => "int32",
            ParamType::Int64 => "int64",
            ParamType::Int128 => "int128",
            ParamType::Float64 => "float64",
        }
    }

    /// DuckDB's name of the type (its `LogicalType` name).
    pub fn duckdb_name(self) -> &'static str {
        match self {
            ParamType::Varchar => "VARCHAR",
            ParamType::Int8 => "TINYINT",
            ParamType::Int16 => "SMALLINT",
            ParamType::Int32 => "INTEGER",
            ParamType::Int64 => "BIGINT",
            ParamType::Int128 => "HUGEINT",
            ParamType::Float64 => "DOUBLE",
        }
    }

    /// The type as `translate_duckdb_to_hana_with_params` takes it: `int128` and `float64` are
    /// [`DuckDbParamType::Other`].
    pub fn duckdb_type(self) -> DuckDbParamType {
        DuckDbParamType::from_duckdb(self.duckdb_name())
    }
}

/// A parameter of a probe: its type and its value (`null`, a string, or a number).
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeParam {
    #[serde(rename = "type")]
    pub param_type: ParamType,
    pub value: serde_json::Value,
}

/// The type, never the value.
impl std::fmt::Debug for ProbeParam {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ProbeParam({}, <redacted>)", self.param_type.name())
    }
}

impl ProbeParam {
    /// The value is `null` or one of the type's (the message names the type only).
    fn check(&self) -> Result<(), String> {
        use serde_json::Value as J;
        let fits = |n: &serde_json::Number, min: i64, max: i64| {
            n.as_i64().is_some_and(|n| (min..=max).contains(&n))
        };
        let ok = match (&self.value, self.param_type) {
            (J::Null, _) => true,
            (J::String(_), ParamType::Varchar) => true,
            (J::Number(n), ParamType::Int8) => fits(n, i8::MIN.into(), i8::MAX.into()),
            (J::Number(n), ParamType::Int16) => fits(n, i16::MIN.into(), i16::MAX.into()),
            (J::Number(n), ParamType::Int32) => fits(n, i32::MIN.into(), i32::MAX.into()),
            (J::Number(n), ParamType::Int64) => n.is_i64(),
            (J::Number(n), ParamType::Int128) => n.is_i64() || n.is_u64(),
            (J::Number(_), ParamType::Float64) => true,
            _ => false,
        };
        if ok {
            Ok(())
        } else {
            Err(format!(
                "a {} parameter whose value is not one",
                self.param_type.name()
            ))
        }
    }
}

/// Whether a probe's result has rows, so that two empty results cannot agree unintentionally.
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Emptiness {
    #[default]
    Nonempty,
    Empty,
}

// ---------------------------------------------------------------------------------------------
// Pairs

/// Where the source engine of a pair reads the seeded tables from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Topology {
    /// Each engine reads its own seeded tables.
    Native,
    /// trex: DuckDB reads the HANA tables through the hana extension's scan, as catalog
    /// `catalog_alias` (the HANA types as that scan maps them).
    TrexHanaScan,
}

/// One engine pair of `pairs.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairConfig {
    pub from: Engine,
    pub to: Engine,
    pub mode: Mode,
    pub topology: Topology,
    /// The catalog the source engine names the tables in (`TrexHanaScan` only).
    pub catalog_alias: Option<String>,
}

impl PairConfig {
    /// `<from>><to>`, by slugs: how reports and `PROBE_PAIRS` name the pair.
    pub fn name(&self) -> String {
        format!("{}>{}", self.from.slug(), self.to.slug())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairsFile {
    #[serde(default)]
    pair: Vec<RawPair>,
    /// Per engine (slug), the seeded tables (as `probe.<table>` names them) its seed leaves out.
    #[serde(default)]
    skip_tables: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPair {
    from: String,
    to: String,
    mode: String,
    topology: Topology,
    #[serde(default)]
    catalog_alias: Option<String>,
}

fn mode_by_name(name: &str) -> Result<Mode, String> {
    match name {
        "compatible" => Ok(Mode::Compatible),
        "preserving" => Ok(Mode::Preserving),
        "exact" => Ok(Mode::Exact),
        other => Err(format!(
            "unknown mode {other:?} (modes: compatible, preserving, exact)"
        )),
    }
}

/// The pairs of a `pairs.toml` text, checked.
pub fn parse_pairs(text: &str) -> Result<Vec<PairConfig>, String> {
    let file: PairsFile = toml::from_str(text).map_err(|e| e.to_string())?;
    let mut pairs: Vec<PairConfig> = Vec::new();
    for raw in file.pair {
        let pair = PairConfig {
            from: engine_by_slug(&raw.from)?,
            to: engine_by_slug(&raw.to)?,
            mode: mode_by_name(&raw.mode)?,
            topology: raw.topology,
            catalog_alias: raw.catalog_alias,
        };
        let name = pair.name();
        if pair.from == pair.to {
            return Err(format!("pair {name}: an engine paired with itself"));
        }
        match (pair.topology, &pair.catalog_alias) {
            (Topology::TrexHanaScan, Some(_)) if pair.from == Engine::DuckDb => {}
            (Topology::TrexHanaScan, _) => {
                return Err(format!(
                    "pair {name}: `trex-hana-scan` needs DuckDB as the source and a `catalog_alias`"
                ))
            }
            (Topology::Native, None) => {}
            (Topology::Native, Some(_)) => {
                return Err(format!(
                    "pair {name}: `catalog_alias` without `trex-hana-scan`"
                ))
            }
        }
        if pairs.iter().any(|p| p.name() == name) {
            return Err(format!("pair {name} listed twice"));
        }
        pairs.push(pair);
    }
    Ok(pairs)
}

/// The pairs of `fixtures/probes/pairs.toml`.
pub fn pairs() -> Vec<PairConfig> {
    parse_pairs(&read("pairs.toml")).unwrap_or_else(|e| panic!("pairs.toml: {e}"))
}

/// The `[skip_tables]` of a `pairs.toml` text, checked: per engine (slug), the seeded tables its
/// seed leaves out (a type it lacks, say), each listed once. A probe reading such a table is
/// skipped on that engine.
pub fn parse_skip_tables(text: &str) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let file: PairsFile = toml::from_str(text).map_err(|e| e.to_string())?;
    let mut out = BTreeMap::new();
    for (slug, tables) in file.skip_tables {
        engine_by_slug(&slug)?;
        let mut set = BTreeSet::new();
        for table in tables {
            if table.trim().is_empty() {
                return Err(format!("[skip_tables] {slug}: an empty table name"));
            }
            if !set.insert(table.clone()) {
                return Err(format!("[skip_tables] {slug}: {table} listed twice"));
            }
        }
        out.insert(slug, set);
    }
    Ok(out)
}

/// The `[skip_tables]` of `fixtures/probes/pairs.toml`, by engine slug.
pub fn skip_tables() -> BTreeMap<String, BTreeSet<String>> {
    parse_skip_tables(&read("pairs.toml")).unwrap_or_else(|e| panic!("pairs.toml: {e}"))
}

// ---------------------------------------------------------------------------------------------
// Expectations

/// An expected decline: the construct of the translation's `Unsupported` error contains
/// `declines`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decline {
    pub declines: String,
}

/// An expected error of the target engine: its code and text contain `error`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorText {
    pub error: String,
}

/// Why a probe cannot run on a pair.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reason {
    pub reason: String,
}

/// What a pair does with the probes that do not agree (`expect/<from>-<to>.toml`). A probe not
/// listed agrees. A probe that fails is never listed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Expectations {
    /// `[unsupported]`: the translation declines the probe.
    pub unsupported: BTreeMap<String, Decline>,
    /// `[target-error]`: translated; the target engine raises an error.
    pub target_error: BTreeMap<String, ErrorText>,
    /// `[not-admitted] ids`: translated, but the parameter values are not admitted.
    pub not_admitted: BTreeSet<String>,
    /// `[skipped]`: only for a missing table or executor.
    pub skipped: BTreeMap<String, Reason>,
}

impl Expectations {
    /// Every listed probe id with its section.
    pub fn listed(&self) -> Vec<(&str, &'static str)> {
        let mut all: Vec<(&str, &'static str)> = Vec::new();
        all.extend(
            self.unsupported
                .keys()
                .map(|id| (id.as_str(), "unsupported")),
        );
        all.extend(
            self.target_error
                .keys()
                .map(|id| (id.as_str(), "target-error")),
        );
        all.extend(
            self.not_admitted
                .iter()
                .map(|id| (id.as_str(), "not-admitted")),
        );
        all.extend(self.skipped.keys().map(|id| (id.as_str(), "skipped")));
        all
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawExpectations {
    #[serde(default)]
    unsupported: BTreeMap<String, Decline>,
    #[serde(default, rename = "target-error")]
    target_error: BTreeMap<String, ErrorText>,
    #[serde(default, rename = "not-admitted")]
    not_admitted: Ids,
    #[serde(default)]
    skipped: BTreeMap<String, Reason>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Ids {
    #[serde(default)]
    ids: Vec<String>,
}

/// The expectations of an `expect/<from>-<to>.toml` text, checked: each id in one section only,
/// no empty texts.
pub fn parse_expectations(text: &str) -> Result<Expectations, String> {
    let raw: RawExpectations = toml::from_str(text).map_err(|e| e.to_string())?;
    let mut not_admitted = BTreeSet::new();
    for id in raw.not_admitted.ids {
        if !not_admitted.insert(id.clone()) {
            return Err(format!("{id} listed twice in [not-admitted]"));
        }
    }
    let exp = Expectations {
        unsupported: raw.unsupported,
        target_error: raw.target_error,
        not_admitted,
        skipped: raw.skipped,
    };
    let empty = exp
        .unsupported
        .iter()
        .filter(|(_, d)| d.declines.trim().is_empty())
        .map(|(id, _)| id)
        .chain(
            exp.target_error
                .iter()
                .filter(|(_, e)| e.error.trim().is_empty())
                .map(|(id, _)| id),
        )
        .chain(
            exp.skipped
                .iter()
                .filter(|(_, r)| r.reason.trim().is_empty())
                .map(|(id, _)| id),
        )
        .next();
    if let Some(id) = empty {
        return Err(format!("{id}: an empty `declines`, `error` or `reason`"));
    }
    {
        let mut sections: BTreeMap<&str, &str> = BTreeMap::new();
        for (id, section) in exp.listed() {
            if let Some(first) = sections.insert(id, section) {
                return Err(format!("{id} listed in [{first}] and in [{section}]"));
            }
        }
    }
    Ok(exp)
}

/// The expectations of the pair `from`>`to`: `fixtures/probes/expect/<from>-<to>.toml` (by
/// slugs; none if the file does not exist). Panics on a malformed file, an id that is not a
/// probe's, or a `not-admitted` probe without parameters.
pub fn expectations(from: Engine, to: Engine) -> Expectations {
    let name = format!("expect/{}-{}.toml", from.slug(), to.slug());
    let path = fixture(&name);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Expectations::default(),
        Err(e) => panic!("{path:?}: {e}"),
    };
    let exp = parse_expectations(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
    let probes = probes();
    for (id, section) in exp.listed() {
        let probe = probes
            .iter()
            .find(|p| p.id == id)
            .unwrap_or_else(|| panic!("{name}: [{section}] lists {id}, which is not a probe"));
        assert!(
            section != "not-admitted" || !probe.params.is_empty(),
            "{name}: {id} is `not-admitted` without parameters"
        );
    }
    exp
}

// ---------------------------------------------------------------------------------------------
// Texts

/// polyglot's dialect for an engine's SQL, where the tests have one.
pub fn dialect_of(engine: Engine) -> Option<DialectType> {
    Some(match engine {
        Engine::DuckDb => DialectType::DuckDB,
        Engine::Hana => DialectType::HANA,
        Engine::PostgreSql => DialectType::PostgreSQL,
        Engine::SqlServer => DialectType::TSQL,
        Engine::Oracle => DialectType::Oracle,
        Engine::BigQuery => DialectType::BigQuery,
        Engine::Spark => DialectType::Spark,
        Engine::Sqlite => DialectType::SQLite,
        Engine::Redshift => DialectType::Redshift,
        Engine::Hive => DialectType::Hive,
        Engine::Snowflake => DialectType::Snowflake,
        _ => return None,
    })
}

fn no_dialect(engine: Engine) -> String {
    format!("no polyglot dialect for {}", engine.slug())
}

/// The text of `probe` for `engine`: its `sql_by` entry, else `sql` if written in `engine`'s
/// SQL, else `sql` transpiled by polyglot (raising on anything it cannot write). An error means
/// the probe is skipped on `engine`.
pub fn text_for(probe: &Probe, engine: Engine) -> Result<String, String> {
    if let Some(text) = probe.sql_by.get(engine.slug()) {
        return Ok(text.clone());
    }
    let written = engine_by_slug(&probe.dialect)?;
    if written == engine {
        return Ok(probe.sql.clone());
    }
    let read = dialect_of(written).ok_or_else(|| no_dialect(written))?;
    let write = dialect_of(engine).ok_or_else(|| no_dialect(engine))?;
    let opts = TranspileOptions::default().with_unsupported_level(UnsupportedLevel::Raise);
    let mut texts = Dialect::get(read)
        .transpile_with(&probe.sql, write, opts)
        .map_err(|e| format!("{} to {}: {e}", written.slug(), engine.slug()))?;
    match texts.len() {
        1 => Ok(texts.remove(0)),
        n => Err(format!(
            "{} to {}: {n} statements",
            written.slug(),
            engine.slug()
        )),
    }
}

/// `sql` (in `engine`'s SQL) with each table reference `probe.<table>` (no catalog; an unquoted
/// `probe` in any case) replaced by `names(schema, table)`, the parts an executor names that
/// table by. The references are found on polyglot's AST; the rest of the text is kept byte for
/// byte. A part equal to the name it replaces keeps its spelling (quotes included); another part
/// is quoted where `engine` would not read it bare as written. Other references (`h.probe.t`,
/// `memory.main.x`, a table function) are left alone.
pub fn qualify(
    sql: &str,
    engine: Engine,
    names: &dyn Fn(&str, &str) -> Vec<String>,
) -> Result<String, String> {
    let dialect = Dialect::get(dialect_of(engine).ok_or_else(|| no_dialect(engine))?);
    let statements = dialect
        .parse(sql)
        .map_err(|e| format!("qualify: not {} SQL: {e}", engine.slug()))?;
    // Byte offset of each character (polyglot's spans count characters), and of the end.
    let offsets: Vec<usize> = sql
        .char_indices()
        .map(|(b, _)| b)
        .chain(std::iter::once(sql.len()))
        .collect();
    let byte = |char_offset: usize| {
        offsets
            .get(char_offset)
            .copied()
            .ok_or_else(|| format!("qualify: a span past the end ({char_offset})"))
    };
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for statement in &statements {
        for table in table_refs(statement) {
            let Some(schema) = &table.schema else {
                continue;
            };
            if table.catalog.is_some() || !is_probe_schema(schema) {
                continue;
            }
            let (Some(start), Some(end)) = (schema.span, table.name.span) else {
                return Err(format!(
                    "qualify: no source position for {}.{}",
                    schema.name, table.name.name
                ));
            };
            let parts = names(&schema.name, &table.name.name);
            let Some(last) = parts.len().checked_sub(1) else {
                return Err(format!(
                    "qualify: no name for {}.{}",
                    schema.name, table.name.name
                ));
            };
            let mut text = Vec::with_capacity(parts.len());
            for (i, part) in parts.iter().enumerate() {
                let original = if i == last { &table.name } else { schema };
                text.push(match original.span {
                    Some(span) if *part == original.name => {
                        sql[byte(span.start)?..byte(span.end)?].to_string()
                    }
                    _ => identifier(part, engine),
                });
            }
            edits.push((byte(start.start)?, byte(end.end)?, text.join(".")));
        }
    }
    edits.sort();
    edits.dedup();
    let in_text = probe_references(&dialect, sql)?;
    if in_text != edits.len() {
        return Err(format!(
            "qualify: {in_text} references to {SCHEMA}.<table> in the text, {} in the AST",
            edits.len()
        ));
    }
    let mut out = String::with_capacity(sql.len() + 8 * edits.len());
    let mut at = 0;
    for (start, end, text) in &edits {
        if *start < at || end < start {
            return Err("qualify: overlapping table references".to_string());
        }
        out.push_str(&sql[at..*start]);
        out.push_str(text);
        at = *end;
    }
    out.push_str(&sql[at..]);
    Ok(out)
}

/// Every table reference of a statement, DML targets included, in no particular order (the same
/// reference may come twice).
fn table_refs(statement: &Expression) -> Vec<&TableRef> {
    let mut refs = Vec::new();
    for node in statement.dfs() {
        match node {
            Expression::Table(t) => refs.push(t.as_ref()),
            Expression::Insert(insert) => refs.push(&insert.table),
            Expression::Update(update) => {
                refs.push(&update.table);
                refs.extend(update.extra_tables.iter());
            }
            Expression::Delete(delete) => {
                refs.push(&delete.table);
                refs.extend(delete.using.iter());
            }
            _ => {}
        }
    }
    refs
}

fn is_probe_schema(schema: &Identifier) -> bool {
    if schema.quoted {
        schema.name == SCHEMA
    } else {
        schema.name.eq_ignore_ascii_case(SCHEMA)
    }
}

/// How many times the text names `probe.` as the first part of a dotted name: the number of
/// references [`qualify`] must find on the AST.
fn probe_references(dialect: &Dialect, sql: &str) -> Result<usize, String> {
    let tokens = dialect
        .tokenize(sql)
        .map_err(|e| format!("qualify: tokenize: {e}"))?;
    let is_dot = |i: usize| {
        tokens
            .get(i)
            .is_some_and(|t| t.token_type == TokenType::Dot)
    };
    Ok((0..tokens.len())
        .filter(|&i| {
            let t = &tokens[i];
            let probe = match t.token_type {
                TokenType::Var | TokenType::Identifier => t.text.eq_ignore_ascii_case(SCHEMA),
                TokenType::QuotedIdentifier => t.text == SCHEMA,
                _ => false,
            };
            probe && is_dot(i + 1) && (i == 0 || !is_dot(i - 1))
        })
        .count())
}

/// `part` as an identifier of `engine`'s SQL: bare where the engine reads it as written, else
/// quoted.
fn identifier(part: &str, engine: Engine) -> String {
    let plain = part
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let bare = plain
        && match engine {
            // Unquoted and quoted names alike are matched ignoring case.
            Engine::DuckDb | Engine::SqlServer | Engine::Sqlite | Engine::SqliteExtended => true,
            // An unquoted name is upper-cased.
            Engine::Hana | Engine::Oracle | Engine::Snowflake => {
                !part.chars().any(|c| c.is_ascii_lowercase())
            }
            // An unquoted name is lower-cased.
            _ => !part.chars().any(|c| c.is_ascii_uppercase()),
        };
    match engine {
        _ if bare => part.to_string(),
        Engine::BigQuery | Engine::Spark | Engine::Hive | Engine::Impala => {
            format!("`{}`", part.replace('`', "``"))
        }
        _ => format!("\"{}\"", part.replace('"', "\"\"")),
    }
}
