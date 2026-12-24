//! The differential runner: each probe of `fixtures/probes` through a pair's translation, run
//! on the pair's two engines ([`run_pair`]), its outcome checked against the pair's
//! `expect/<from>-<to>.toml` ([`gate`]) and printed ([`report`]).
//!
//! ## One probe on one pair
//!
//! The probe's text for the source engine ([`text_for`]) names the seeded tables as the source
//! executor does ([`qualify`]) and is translated through the engine API ([`translate`],
//! `translate_between`) against the target's catalog (`Exact` needs one): under trex's
//! topology through trex's scan, named by position; natively with the source's own column
//! types merged into the target's catalog. A pair works by data (`pairs.toml`, `expect/`).
//! Then:
//!
//! - declined by the translation ([`TranslateError::Unsupported`]): [`Outcome::Declines`] with the
//!   construct, nothing runs;
//! - translated, the parameter values not admitted (`Admission::admits`): the source runs it
//!   (trex does), so the probe still runs on both engines and whether they would agree is
//!   reported, [`Outcome::NotAdmitted`];
//! - translated and admitted: the source's result (the truth) and the target's result of the
//!   translation must be equal, [`Outcome::Agrees`]; an error of the target is
//!   [`Outcome::TargetError`]; anything else [`Outcome::Fails`].
//!
//! Without a target executor (`to == None`, the offline check) only the source runs: a
//! translated probe agrees when the source returns its rows and as many columns as the
//! translation, translated against a catalog derived from the source's seed.
//!
//! A probe reading a table its engines' seeds leave out (`pairs.toml` `[skip_tables]`), or with no
//! text for the source engine, is [`Outcome::Skipped`].
//!
//! ## Equal results
//!
//! - Rows: as a multiset, or in order when the probe is `ordered`; each probe says whether the
//!   truth has rows (`rows`), so two empty results cannot agree unintentionally.
//! - Values: in the kind of their column on the source side ([`conform`]); floats bit for bit,
//!   unless the probe is `approx` (13 significant digits). A probe that agrees only
//!   approximately fails with both values shown.
//! - Under [`Topology::TrexHanaScan`] the target's values are read as trex's hana scan delivers
//!   them ([`trex_value`]); its columns must be `c1` … `cN` (trex reads a pushed-down result by
//!   position) and each column's type must be the source's up to what trex's outer `CAST`
//!   removes ([`cast_removes`], on the driver's result types); a target `DOUBLE` the source
//!   types `DECIMAL(p,s)` is cast so by the source first ([`outer_decimal_cast`]). Only there
//!   is a value of another kind converted into its column's (a `DOUBLE` for a decimal, a text
//!   for a date or timestamp).
//! - Natively the result is the target's own type: each column must be of the source's family
//!   ([`kinds`]: exact number, float, boolean, text, date, timestamp), and a value of another
//!   kind equals nothing.
//! - An `ORDER BY` at the top level of the translation needs `ordered`, or `ties` with the reason
//!   in `note` ([`order_check`]), so that no written order goes unchecked.
//!
//! ## Values never shown
//!
//! A parameter's value never appears in an outcome or a report: an engine's error of a statement
//! run with values shows its kind only ([`withheld`], applied here too where an executor ran the
//! statement without binding), and differing rows of a probe with parameters are counted, not
//! shown.

use super::cells::{conform_rows, float, kinds, trex_value, withheld, Cell};
use super::exec_duckdb::as_hana;
use super::exec_hana::{cast_removes, trex_type};
use super::format::{
    pairs, qualify, skip_tables, text_for, Emptiness, Expectations, PairConfig, Probe, Topology,
    SCHEMA,
};
use super::{seed_for, Bound, Executor, Rows, Table};
use sqlrender_core::engine::{
    self, capabilities, column_type, views, Catalog, Engine, Fallback, Mode, NType, NameScope,
    Options, OutputNames, Translated,
};
use sqlrender_core::{
    translate_between, translate_duckdb_to_hana_with_params, DuckDbParamType, HanaCatalog,
    HanaColumn, HanaTable, ParamStyle, ParamValue, PushdownSql, TranslateError,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

/// What a probe did on a pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Translated and equal on both engines (offline: translated, and the source returns its
    /// rows and as many columns as the translation).
    Agrees,
    /// The translation declines it, with this construct.
    Declines(String),
    /// Translated; the target engine raised this error.
    TargetError(String),
    /// Translated, but the parameter values are not admitted; whether the target would agree
    /// (empty offline).
    NotAdmitted(String),
    /// Wrong: never listed in an expectation file.
    Fails(String),
    /// Not run on this pair, and why.
    Skipped(String),
}

/// How a report names an engine.
pub fn display(engine: Engine) -> &'static str {
    match engine {
        Engine::DuckDb => "DuckDB",
        Engine::Hana => "HANA",
        Engine::PostgreSql => "PostgreSQL",
        Engine::SqlServer => "SQL Server",
        Engine::Oracle => "Oracle",
        other => other.slug(),
    }
}

/// The pairs of `pairs.toml` that `PROBE_PAIRS` (a comma list of `<from>><to>` slugs) names; all
/// of them when it is unset or empty. Panics on a name that is not a pair.
pub fn selected_pairs() -> Vec<PairConfig> {
    let all = pairs();
    let wanted: Vec<String> = std::env::var("PROBE_PAIRS")
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if wanted.is_empty() {
        return all;
    }
    for name in &wanted {
        assert!(
            all.iter().any(|p| p.name() == *name),
            "PROBE_PAIRS names {name}, which is not a pair of pairs.toml"
        );
    }
    all.into_iter()
        .filter(|p| wanted.contains(&p.name()))
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Catalogs and translation

/// A target's tables in its schema `schema`, as the translation reads them: names found
/// ignoring case (as DuckDB binds them; HANA's are matched in its folded case by the
/// translation); a name matching two tables binds none. Under the native topology, `source`
/// holds the source engine's tables of the same names (merged by lower-cased name): each
/// column's source type is the source's own type of it.
#[derive(Debug, Clone)]
pub struct TargetCatalog {
    pub schema: String,
    pub tables: Vec<Table>,
    /// The source engine and its seeded tables, when it reads its own.
    pub source: Option<(Engine, Vec<Table>)>,
}

impl TargetCatalog {
    /// The one table named `name` (ignoring case) in `schema`.
    fn find(&self, schema: &str, name: &str) -> Option<&Table> {
        if schema != self.schema {
            return None;
        }
        let mut found = self
            .tables
            .iter()
            .filter(|t| t.name.eq_ignore_ascii_case(name));
        match (found.next(), found.next()) {
            (Some(t), None) => Some(t),
            _ => None,
        }
    }

    /// The source's type of column `column` of table `table`, names compared in ASCII lower case.
    fn source_type(&self, table: &str, column: &str) -> Option<NType> {
        let (engine, tables) = self.source.as_ref()?;
        let t = tables.iter().find(|t| t.name.eq_ignore_ascii_case(table))?;
        let c = t
            .columns
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(column))?;
        column_type(*engine, &c.target_type)
    }
}

impl HanaCatalog for TargetCatalog {
    fn schema(&self, name: &str) -> Option<String> {
        name.eq_ignore_ascii_case(&self.schema)
            .then(|| self.schema.clone())
    }

    fn table(&self, schema: &str, name: &str) -> Option<HanaTable> {
        let t = self.find(schema, name)?;
        Some(HanaTable {
            name: t.name.clone(),
            columns: t
                .columns
                .iter()
                .map(|c| HanaColumn {
                    name: c.name.clone(),
                    data_type: c.target_type.clone(),
                })
                .collect(),
        })
    }
}

impl Catalog for TargetCatalog {
    fn schema(&self, name: &str) -> Option<String> {
        HanaCatalog::schema(self, name)
    }

    fn table(&self, schema: &str, name: &str) -> Option<engine::Table> {
        let t = self.find(schema, name)?;
        Some(engine::Table {
            name: t.name.clone(),
            columns: t
                .columns
                .iter()
                .map(|c| engine::Column {
                    name: c.name.clone(),
                    target_type: c.target_type.clone(),
                    source_type: self.source_type(&t.name, &c.name),
                })
                .collect(),
        })
    }
}

/// The target's catalog without the target: derived from the source's seeded tables `native`
/// (its own names and types), where the pair has a derivation (DuckDB to HANA:
/// [`as_hana`], `Catalog::like_hana` of the old runner). The offline check runs only pairs
/// whose source is DuckDB.
pub fn offline_catalog(pair: &PairConfig, native: Vec<Table>) -> Result<TargetCatalog, String> {
    match (pair.from, pair.to) {
        (Engine::DuckDb, Engine::Hana) => Ok(TargetCatalog {
            schema: super::exec_hana::SCHEMA.to_string(),
            tables: as_hana(native),
            source: None,
        }),
        _ => Err(format!(
            "no {} catalog without {}",
            pair.to.slug(),
            pair.to.slug()
        )),
    }
}

/// Whether the runner translates for the pair in its mode (`Err` says why not): `Exact` where
/// the engine API proves the pair ([`capabilities`]), with a `catalog_alias` under trex's
/// topology.
pub fn translator(pair: &PairConfig) -> Result<(), String> {
    match pair.mode {
        Mode::Exact if !capabilities(pair.from, pair.to).exact => Err(format!(
            "pair {}: no proven translation (Exact)",
            pair.name()
        )),
        Mode::Exact if pair.topology == Topology::TrexHanaScan && pair.catalog_alias.is_none() => {
            Err(format!("pair {}: no `catalog_alias`", pair.name()))
        }
        Mode::Exact => Ok(()),
        mode => Err(format!(
            "no translation for pair {} in mode {mode:?}",
            pair.name()
        )),
    }
}

/// The options of the pair's translation: under trex's topology the target's columns through
/// trex's scan, named by position (as trex calls it); natively, each engine's own tables, the
/// source's types in the catalog, names as written, `source_schema` the source session's. The
/// parameters are written `$n` for a DuckDB or PostgreSQL target, `?` otherwise.
fn options<'a>(
    pair: &PairConfig,
    catalog: &'a TargetCatalog,
    source_schema: Option<&str>,
    params: Vec<NType>,
) -> Options<'a> {
    let trex = pair.topology == Topology::TrexHanaScan;
    Options {
        mode: pair.mode,
        catalog: Some(catalog),
        view: if trex {
            &views::TREX_HANA_SCAN
        } else {
            &views::NATIVE
        },
        names: NameScope {
            catalog_alias: pair.catalog_alias.clone(),
            default_schema: if trex {
                None
            } else {
                source_schema.map(str::to_string)
            },
        },
        params,
        // The DuckDB executor types each parameter by its `$n` (`exec_duckdb::typed_nulls`);
        // PostgreSQL has `$n` only.
        param_style: if matches!(pair.to, Engine::DuckDb | Engine::PostgreSql) {
            ParamStyle::Dollar
        } else {
            ParamStyle::Question
        },
        output: if trex {
            OutputNames::Positional
        } else {
            OutputNames::AsWritten
        },
        fallback: Fallback::Decline,
        ..Options::default()
    }
}

/// The translation of `sql` (the source's text, tables named as the source executor names
/// them, `source_schema` its session's schema) for the pair through the engine API, with the
/// parameters' types; `Err` when the pair has no translation in its mode ([`translator`]).
pub fn translate(
    pair: &PairConfig,
    sql: &str,
    catalog: &TargetCatalog,
    source_schema: Option<&str>,
    types: &[NType],
) -> Result<Result<Translated, TranslateError>, String> {
    translator(pair)?;
    let opts = options(pair, catalog, source_schema, types.to_vec());
    Ok(translate_between(sql, pair.from, pair.to, &opts))
}

/// The DuckDB to HANA translation of `sql`, as trex calls it (`fixtures/duckdb_to_hana/
/// snapshot.txt` pins its fields): `Err` for another pair.
pub fn pushdown(
    pair: &PairConfig,
    sql: &str,
    catalog: &TargetCatalog,
    types: &[DuckDbParamType],
) -> Result<Result<PushdownSql, TranslateError>, String> {
    match (pair.from, pair.to, pair.catalog_alias.as_deref()) {
        (Engine::DuckDb, Engine::Hana, Some(alias)) => Ok(translate_duckdb_to_hana_with_params(
            sql, alias, None, catalog, types,
        )),
        _ => Err(format!("pair {}: not trex's pushdown", pair.name())),
    }
}

/// The types of a probe's parameters, as the DuckDB to HANA translation takes them.
pub fn param_types(probe: &Probe) -> Vec<DuckDbParamType> {
    probe
        .params
        .iter()
        .map(|p| p.param_type.duckdb_type())
        .collect()
}

/// The types of a probe's parameters, as the engine API takes them (the DuckDB to HANA
/// translation's, for every pair: the walker takes the same types).
pub fn neutral_param_types(probe: &Probe) -> Vec<NType> {
    param_types(probe).into_iter().map(NType::from).collect()
}

/// `sql`, the source's text of a probe with `params` parameters, with its parameter markers
/// as the source engine writes them, and for each marker in order the probe's parameter (from
/// 0) it binds; None where the text and the probe's parameters are kept as they are. HANA
/// has `?` only, bound in the order they appear: each `$n` outside quotes and comments is
/// written `?` binding parameter `n` (a `$n` repeated or out of order binds its value again);
/// a `$n` past `params` leaves the text as it is. Another engine's text is kept.
pub fn source_markers(sql: &str, source: Engine, params: usize) -> (String, Option<Vec<usize>>) {
    let identity = || (sql.to_string(), None);
    if source != Engine::Hana {
        return identity();
    }
    let bytes = sql.as_bytes();
    let (mut out, mut order) = (String::with_capacity(sql.len()), Vec::new());
    let (mut i, mut copied) = (0, 0);
    while i < bytes.len() {
        let rest = &sql[i..];
        let skip_to = move |end: &str, from: usize| {
            rest[from..]
                .find(end)
                .map_or(sql.len(), |at| i + from + at + end.len())
        };
        match bytes[i] {
            b'\'' => i = skip_to("'", 1),
            b'"' => i = skip_to("\"", 1),
            b'-' if rest.starts_with("--") => i = skip_to("\n", 2),
            b'/' if rest.starts_with("/*") => i = skip_to("*/", 2),
            // A `?` with `$n` markers would bind in neither's order.
            b'?' => return identity(),
            b'$' if i == 0
                || !(bytes[i - 1].is_ascii_alphanumeric()
                    || bytes[i - 1] == b'_'
                    || bytes[i - 1] == b'$') =>
            {
                let digits = rest[1..].bytes().take_while(u8::is_ascii_digit).count();
                let n: usize = match rest[1..1 + digits].parse() {
                    Ok(n) if (1..=params).contains(&n) => n,
                    Ok(_) => return identity(),
                    Err(_) => {
                        i += 1;
                        continue;
                    }
                };
                out.push_str(&sql[copied..i]);
                out.push('?');
                order.push(n - 1);
                i += 1 + digits;
                copied = i;
            }
            // Whole characters: `rest` starts on one.
            _ => i += rest.chars().next().map_or(1, char::len_utf8),
        }
    }
    if order.is_empty() {
        return identity();
    }
    out.push_str(&sql[copied..]);
    (out, Some(order))
}

/// `values` for each marker of `order` ([`source_markers`]), or as they are.
fn rebind<T: Clone>(values: Vec<T>, order: Option<&[usize]>) -> Vec<T> {
    match order {
        None => values,
        Some(order) => order.iter().map(|&i| values[i].clone()).collect(),
    }
}

/// The values as the pushdown checks them (an error names the type only).
fn param_values(binds: &[Bound]) -> Result<Vec<ParamValue<'_>>, String> {
    binds
        .iter()
        .map(|b| match b {
            Bound::Null(_) => Ok(ParamValue::Null),
            Bound::Text(s) => Ok(ParamValue::Text(s)),
            Bound::Integer(t, n) => i64::try_from(*n)
                .map(ParamValue::Integer)
                .map_err(|_| format!("a {} value outside BIGINT", t.name())),
            Bound::Float(_) => Err("a float64 parameter has no value the pushdown checks".into()),
        })
        .collect()
}

/// An engine's error of a statement of a probe with parameters: its kind only, even where the
/// executor ran the statement without binding (a translation with no `?` of a probe with
/// parameters), and never withheld twice.
fn redacted(e: String, binds: &[Bound]) -> String {
    if binds.is_empty() || e.contains("(message withheld: ") {
        e
    } else {
        withheld(e, binds)
    }
}

// ---------------------------------------------------------------------------------------------
// Order

/// For a probe that would agree: a top-level `ORDER BY` in the translation needs `ordered`
/// (compare row sequences) or `ties` with the reason in `note`, so that no written order goes
/// unchecked.
pub fn order_check(probe: &Probe, target: Engine, target_sql: &str) -> Option<String> {
    let target = display(target);
    let top = top_level_order_by(target_sql);
    let noted = probe.note.as_deref().is_some_and(|n| !n.trim().is_empty());
    match (top, probe.ordered, probe.ties) {
        (_, true, true) => Some("both `ordered` and `ties`".into()),
        (true, false, false) => Some(format!(
            "the {target} SQL has a top-level ORDER BY: set `ordered`, or `ties` with the \
             reason in `note`\n    {target} SQL: {target_sql}"
        )),
        (true, false, true) if !noted => Some("`ties` without the reason in `note`".into()),
        (false, _, true) => Some(format!(
            "`ties`, but the {target} SQL has no top-level ORDER BY\n    {target} SQL: {target_sql}"
        )),
        _ => None,
    }
}

/// Whether `sql` has `ORDER BY` (any run of whitespace between the words) outside
/// parentheses, quoted identifiers and string literals.
pub fn top_level_order_by(sql: &str) -> bool {
    let bytes = sql.as_bytes();
    let (mut depth, mut quote) = (0usize, None::<u8>);
    for (i, &b) in bytes.iter().enumerate() {
        match (quote, b) {
            (Some(q), _) if b == q => quote = None,
            (Some(_), _) => {}
            (None, b'\'' | b'"') => quote = Some(b),
            (None, b'(') => depth += 1,
            (None, b')') => depth = depth.saturating_sub(1),
            (None, _) if depth == 0 && order_by_at(bytes, i) => return true,
            _ => {}
        }
    }
    false
}

/// Whether the words `ORDER` and `BY`, in any case and with any run of whitespace (spaces,
/// tabs, newlines) between them, start at `bytes[i]` and stand alone.
fn order_by_at(bytes: &[u8], i: usize) -> bool {
    let word = |at: usize, w: &[u8]| {
        bytes.len() >= at + w.len() && bytes[at..at + w.len()].eq_ignore_ascii_case(w)
    };
    let alone =
        |at: usize| at == 0 || !(bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_');
    if !alone(i) || !word(i, b"ORDER") {
        return false;
    }
    let mut j = i + 5;
    let gap = j;
    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
        j += 1;
    }
    let end = j + 2;
    j > gap
        && word(j, b"BY")
        && (end == bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_'))
}

// ---------------------------------------------------------------------------------------------
// Running

/// An engine that is not connected: it only names itself. The target the source sets up its
/// view of the seed for ([`Executor::source_view`]) in the offline check.
pub struct Unconnected(pub Engine);

impl Executor for Unconnected {
    fn engine(&self) -> Engine {
        self.0
    }

    fn seed(&mut self, _statements: &[String]) -> Result<(), String> {
        Err(format!("{} is not connected", self.0.slug()))
    }

    fn names(&self, schema: &str, table: &str) -> Vec<String> {
        vec![schema.to_string(), table.to_string()]
    }

    fn catalog(&self, _schema: &str) -> Vec<Table> {
        Vec::new()
    }

    fn query(&mut self, _sql: &str, _binds: &[Bound]) -> Result<Rows, String> {
        Err(format!("{} is not connected", self.0.slug()))
    }

    fn source_view(&mut self, _topology: Topology, _target: &dyn Executor) -> Result<(), String> {
        Err(format!("{} is not connected", self.0.slug()))
    }
}

/// A probe translated, ready to run.
struct Ready {
    /// The source's text, tables named as the source executor names them.
    source_sql: String,
    /// The values of the source's parameter markers, in order (the probe's `$1` first, or one
    /// per `?` of a source that has `?` only, see [`source_markers`]).
    binds: Vec<Bound>,
    /// The target's statement.
    sql: String,
    /// For each parameter of `sql`, in order, the probe's parameter it binds.
    target_binds: Vec<usize>,
    /// The number of the translation's result columns.
    columns: usize,
    admitted: bool,
}

/// The probe's translation, or its outcome when there is nothing to run.
fn prepare(
    pair: &PairConfig,
    probe: &Probe,
    from: &dyn Executor,
    catalog: &Result<TargetCatalog, String>,
    skips: &BTreeMap<String, BTreeSet<String>>,
) -> Result<Ready, Outcome> {
    let text = text_for(probe, pair.from)
        .map_err(|e| Outcome::Skipped(format!("no {} text: {e}", pair.from.slug())))?;
    let read: RefCell<Vec<String>> = RefCell::new(Vec::new());
    let source_sql = qualify(&text, pair.from, &|s: &str, t: &str| {
        read.borrow_mut().push(t.to_string());
        from.names(s, t)
    })
    .map_err(Outcome::Skipped)?;
    // The source's parameter markers, each with the probe's parameter it binds.
    let (source_sql, order) = source_markers(&source_sql, pair.from, probe.params.len());
    for table in read.borrow().iter() {
        for engine in [pair.from, pair.to] {
            if skips
                .get(engine.slug())
                .is_some_and(|tables| tables.contains(table))
            {
                return Err(Outcome::Skipped(format!(
                    "table {table} is not seeded on {} ([skip_tables]): no probe evidence there",
                    engine.slug()
                )));
            }
        }
    }
    let catalog = catalog.as_ref().map_err(|e| Outcome::Fails(e.clone()))?;
    let names = from.names(SCHEMA, "t");
    let source_schema = names.len().checked_sub(2).map(|i| names[i].as_str());
    let types = rebind(neutral_param_types(probe), order.as_deref());
    let translated = match translate(pair, &source_sql, catalog, source_schema, &types) {
        Err(no_translation) => return Err(Outcome::Fails(no_translation)),
        Ok(Err(TranslateError::Unsupported { construct, .. })) => {
            return Err(Outcome::Declines(construct))
        }
        Ok(Err(e)) => return Err(Outcome::Fails(format!("not translated: {e:?}"))),
        Ok(Ok(translated)) => translated,
    };
    let all: Vec<Bound> = probe
        .params
        .iter()
        .map(Bound::of)
        .collect::<Result<_, _>>()
        .map_err(Outcome::Fails)?;
    let binds = rebind(all, order.as_deref());
    let admitted = translated
        .admits
        .admits(&param_values(&binds).map_err(Outcome::Fails)?);
    let sql = translated.statements.into_iter().next().unwrap_or_default();
    if admitted {
        if let Some(failed) = order_check(probe, pair.to, &sql) {
            return Err(Outcome::Fails(failed));
        }
    }
    Ok(Ready {
        source_sql,
        binds,
        sql,
        target_binds: translated.binds,
        columns: translated.columns.unwrap_or_default(),
        admitted,
    })
}

/// A failure when the truth's emptiness is not the probe's `rows`.
fn emptiness(probe: &Probe, source: Engine, rows: &Rows) -> Option<Outcome> {
    let actual = if rows.rows.is_empty() {
        Emptiness::Empty
    } else {
        Emptiness::Nonempty
    };
    (actual != probe.rows).then(|| {
        Outcome::Fails(format!(
            "the {} truth is {actual:?}, the probe says {:?}",
            display(source),
            probe.rows
        ))
    })
}

/// The source's result of the probe, or its failure.
fn truth(probe: &Probe, t: &Ready, from: &mut dyn Executor) -> Result<Rows, Outcome> {
    let source = display(from.engine());
    let rows = from
        .query(&t.source_sql, &t.binds)
        .map_err(|e| Outcome::Fails(format!("{source}: {}", redacted(e, &t.binds))))?;
    match emptiness(probe, from.engine(), &rows) {
        Some(failed) => Err(failed),
        None => Ok(rows),
    }
}

/// Offline: the source runs the probe, and the translation has as many columns.
fn offline(probe: &Probe, t: &Ready, from: &mut dyn Executor) -> Outcome {
    let rows = match truth(probe, t, from) {
        Ok(rows) => rows,
        Err(failed) => return failed,
    };
    if rows.columns.len() != t.columns {
        return Outcome::Fails(format!(
            "{} returns {} columns, the translation {}",
            display(from.engine()),
            rows.columns.len(),
            t.columns
        ));
    }
    if t.admitted {
        Outcome::Agrees
    } else {
        Outcome::NotAdmitted(String::new())
    }
}

/// Both engines: the source's result and the target's result of the translation, compared;
/// for values not admitted, whether the target would agree.
fn live(
    pair: &PairConfig,
    probe: &Probe,
    t: &Ready,
    from: &mut dyn Executor,
    to: &mut dyn Executor,
) -> Outcome {
    let rows = match truth(probe, t, from) {
        Ok(rows) => rows,
        Err(failed) => return failed,
    };
    let outcome = compare(pair, probe, t, &rows, from, to);
    if t.admitted {
        return outcome;
    }
    // trex runs it on the source; whether the target would agree is reported only.
    let target = display(pair.to);
    Outcome::NotAdmitted(match outcome {
        Outcome::Agrees => format!("{target} would agree"),
        Outcome::Fails(why) => format!(
            "{target} would not agree: {}",
            why.lines().next().unwrap_or_default()
        ),
        Outcome::TargetError(e) => format!(
            "{target} would not agree: {target}: {}",
            e.lines().next().unwrap_or_default()
        ),
        Outcome::Declines(_) | Outcome::NotAdmitted(_) | Outcome::Skipped(_) => String::new(),
    })
}

/// The target's result of the translation against the truth.
fn compare(
    pair: &PairConfig,
    probe: &Probe,
    t: &Ready,
    truth: &Rows,
    from: &mut dyn Executor,
    to: &mut dyn Executor,
) -> Outcome {
    let (source, target) = (display(pair.from), display(pair.to));
    let sql = &t.sql;
    let target_binds: Vec<Bound> = t.target_binds.iter().map(|&i| t.binds[i].clone()).collect();
    let mut result = match to.query(sql, &target_binds) {
        Ok(rows) => rows,
        Err(e) => return Outcome::TargetError(redacted(e, &t.binds)),
    };
    let trex = pair.topology == Topology::TrexHanaScan;
    let names = |r: &Rows| -> Vec<String> { r.columns.iter().map(|(n, _)| n.clone()).collect() };
    let (truth_names, target_names) = (names(truth), names(&result));
    let columns_ok = if trex {
        // trex names the columns c1 … cN by the source's DESCRIBE, by position.
        let positional: Vec<String> = (1..=t.columns).map(|i| format!("c{i}")).collect();
        target_names == positional && truth_names.len() == t.columns
    } else {
        target_names.len() == truth_names.len() && truth_names.len() == t.columns
    };
    if !columns_ok {
        return Outcome::Fails(format!(
            "columns: {source} {truth_names:?}, {target} {target_names:?}, translation {}\n    \
             {target} SQL: {sql}",
            t.columns
        ));
    }
    if trex {
        let types: Vec<String> = truth
            .columns
            .iter()
            .zip(&result.columns)
            .filter(|((_, d), (_, h))| !cast_removes(h, d))
            .map(|((n, d), (_, h))| format!("{n}: {source} {d}, {target} {h} as {}", trex_type(h)))
            .collect();
        if !types.is_empty() {
            return Outcome::Fails(format!(
                "column types: {}\n    {target} SQL: {sql}",
                types.join("; ")
            ));
        }
    }
    if !trex {
        // A native pair's result is the target's own type: each column of the same family
        // (`Kind`) as the source's, by its first value that is not `NULL`; a value converted
        // into another family would hide a translation of another type.
        let (want, have) = (
            kinds(truth.columns.len(), &truth.rows),
            kinds(result.columns.len(), &result.rows),
        );
        let families: Vec<String> = truth
            .columns
            .iter()
            .zip(&result.columns)
            .zip(want.iter().zip(&have))
            .filter_map(|(((n, d), (_, h)), found)| match found {
                (Some(w), Some(g)) if w != g => {
                    Some(format!("{n}: {source} {d} ({w:?}), {target} {h} ({g:?})"))
                }
                _ => None,
            })
            .collect();
        if !families.is_empty() {
            return Outcome::Fails(format!(
                "column type families: {}\n    {target} SQL: {sql}",
                families.join("; ")
            ));
        }
    }
    if trex {
        if let Err(e) = outer_decimal_cast(from, truth, &mut result) {
            return Outcome::Fails(e);
        }
    }
    let target_rows: Vec<Vec<Cell>> = if trex {
        let types: Vec<&str> = result.columns.iter().map(|(_, t)| t.as_str()).collect();
        result
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .zip(&types)
                    .map(|(c, ty)| trex_value(c, ty))
                    .collect()
            })
            .collect()
    } else {
        result.rows.clone()
    };
    // Values of another kind are converted under trex's topology only (its scan's types);
    // natively a value of another kind equals nothing (see `conform`).
    let kinds = kinds(truth.columns.len(), &truth.rows);
    let cells = |approximate: bool| {
        (
            conform_rows(&truth.rows, &kinds, approximate, probe.ordered, trex),
            conform_rows(&target_rows, &kinds, approximate, probe.ordered, trex),
        )
    };
    let (want, have) = cells(probe.approx);
    if want == have {
        return Outcome::Agrees;
    }
    let approximately = !probe.approx && {
        let (w, h) = cells(true);
        w == h
    };
    let what = if probe.approx {
        "rows differ even to 13 significant digits"
    } else if approximately {
        "rows agree only to 13 significant digits (bit-exact by default; `approx` is a ruling)"
    } else {
        "rows differ"
    };
    // The rows of a probe with parameters may hold their values: only their number is shown.
    let rows = if probe.params.is_empty() {
        format!(
            "differing rows ({source} | {target}):\n{}",
            differing(&want, &have)
        )
    } else {
        format!(
            "{} {source} rows, {} {target} rows (values withheld: the probe has parameters)",
            want.len(),
            have.len()
        )
    };
    Outcome::Fails(format!(
        "{what}{}\n    {target} SQL: {sql}\n    {rows}",
        if probe.ordered { " (in order)" } else { "" },
    ))
}

/// trex's outer `CAST` of a target `DOUBLE` column to the source's `DECIMAL(p,s)` (see
/// [`cast_removes`]), run on the source (DuckDB) for each value: this cast changes the value,
/// and is DuckDB's own conversion of the same `DOUBLE` (the translator's "Decimal output
/// columns"). The result is kept as the `DOUBLE` of its decimal text, which [`conform`]
/// compares as an exact number (the probes' decimals have fewer than 16 significant digits,
/// which a `DOUBLE`'s shortest text keeps). An error names the column and the type, never a
/// value of a row.
///
/// [`conform`]: super::cells::conform
fn outer_decimal_cast(
    from: &mut dyn Executor,
    truth: &Rows,
    target: &mut Rows,
) -> Result<(), String> {
    for (i, (_, ty)) in truth.columns.iter().enumerate() {
        let double = target.columns.get(i).is_some_and(|(_, h)| h == "DOUBLE");
        if !ty.starts_with("DECIMAL(") || !double {
            continue;
        }
        let sql = format!("SELECT CAST(CAST($1 AS DOUBLE) AS {ty})::VARCHAR");
        let failed = |why: &str| format!("outer CAST of column {} to {ty}: {why}", i + 1);
        for row in &mut target.rows {
            let Some(Cell::Approx(x)) = row.get(i) else {
                continue;
            };
            let x: f64 = x
                .parse()
                .map_err(|_| failed("a value that is not a float"))?;
            let binds = [Bound::Float(x)];
            let cast = from
                .query(&sql, &binds)
                .map_err(|e| failed(&withheld(e, &binds)))?;
            let text = match cast.rows.first().and_then(|r| r.first()) {
                Some(Cell::Text(text)) => text.clone(),
                Some(_) => return Err(failed("a value that is not text")),
                None => return Err(failed("no row")),
            };
            let value: f64 = text
                .parse()
                .map_err(|_| failed("a text that is not a float"))?;
            row[i] = Cell::Approx(float(value, false));
        }
    }
    Ok(())
}

/// The rows that differ, side by side (by position), at most a dozen.
fn differing(want: &[Vec<Cell>], have: &[Vec<Cell>]) -> String {
    const MAX: usize = 12;
    let row = |r: Option<&Vec<Cell>>| match r {
        Some(r) => format!(
            "({})",
            r.iter().map(Cell::to_string).collect::<Vec<_>>().join(", ")
        ),
        None => "(no row)".to_string(),
    };
    let mut out = String::new();
    let mut shown = 0;
    for i in 0..want.len().max(have.len()) {
        let (w, h) = (want.get(i), have.get(i));
        if w != h {
            if shown == MAX {
                out.push_str("      …\n");
                break;
            }
            let _ = writeln!(out, "      {} | {}", row(w), row(h));
            shown += 1;
        }
    }
    out
}

/// Runs `probes` on `pair`: seeds `from` (and `to`), sets up the source's view of the seed for
/// the pair's topology, and gives each probe's outcome in probe order. With `to == None`, the
/// offline check: translations against a catalog derived from the source's seed, and the source
/// alone runs them. Panics if seeding fails or the target's catalog is empty.
pub fn run_pair(
    pair: &PairConfig,
    probes: &[Probe],
    from: &mut dyn Executor,
    mut to: Option<&mut dyn Executor>,
) -> Vec<(String, Outcome)> {
    let name = pair.name();
    assert_eq!(from.engine(), pair.from, "pair {name}: the source executor");
    from.seed(&seed_for(pair.from))
        .unwrap_or_else(|e| panic!("pair {name}: {e}"));
    let catalog = match to.as_mut() {
        Some(target) => {
            assert_eq!(target.engine(), pair.to, "pair {name}: the target executor");
            target
                .seed(&seed_for(pair.to))
                .unwrap_or_else(|e| panic!("pair {name}: {e}"));
            let names = target.names(SCHEMA, "t");
            let schema = names[names.len().saturating_sub(2)].clone();
            let tables = target.catalog(&schema);
            assert!(
                !tables.is_empty(),
                "pair {name}: no seeded tables in {}'s catalog",
                pair.to.slug()
            );
            // Natively the source reads its own tables of the same names: their types are the
            // source types.
            let source = (pair.topology == Topology::Native).then(|| {
                let names = from.names(SCHEMA, "t");
                let schema = names[names.len().saturating_sub(2)].clone();
                (pair.from, from.catalog(&schema))
            });
            Ok(TargetCatalog {
                schema,
                tables,
                source,
            })
        }
        None => offline_catalog(pair, from.catalog(SCHEMA)),
    };
    let view = match to.as_deref() {
        Some(target) => from.source_view(pair.topology, target),
        None => from.source_view(pair.topology, &Unconnected(pair.to)),
    };
    view.unwrap_or_else(|e| panic!("pair {name}: {e}"));
    // A pair the runner cannot translate for, or (offline) has no catalog for, is a configuration
    // error: one line, not an outcome per probe.
    translator(pair).unwrap_or_else(|e| panic!("{e}"));
    if let Err(e) = &catalog {
        panic!("pair {name}: {e}");
    }
    let skips = skip_tables();
    let mut outcomes = Vec::with_capacity(probes.len());
    for probe in probes {
        let outcome = match prepare(pair, probe, &*from, &catalog, &skips) {
            Err(outcome) => outcome,
            Ok(t) => match to.as_mut() {
                None => offline(probe, &t, &mut *from),
                Some(target) => live(pair, probe, &t, &mut *from, &mut **target),
            },
        };
        outcomes.push((probe.id.clone(), outcome));
    }
    outcomes
}

// ---------------------------------------------------------------------------------------------
// Gate

/// The pair's expectation file, as messages name it.
fn expect_file(pair: &PairConfig) -> String {
    format!("expect/{}-{}.toml", pair.from.slug(), pair.to.slug())
}

/// The section of an expectation file that lists an outcome, if one may.
fn section_of(outcome: &Outcome) -> Option<&'static str> {
    match outcome {
        Outcome::Declines(_) => Some("unsupported"),
        Outcome::TargetError(_) => Some("target-error"),
        Outcome::NotAdmitted(_) => Some("not-admitted"),
        Outcome::Skipped(_) => Some("skipped"),
        Outcome::Agrees | Outcome::Fails(_) => None,
    }
}

/// The entry that would list `id` with `outcome`.
fn entry(id: &str, outcome: &Outcome) -> String {
    match outcome {
        Outcome::Declines(c) => format!("[unsupported] \"{id}\" = {{ declines = {c:?} }}"),
        Outcome::TargetError(e) => format!(
            "[target-error] \"{id}\" = {{ error = … }} (the error: {})",
            e.lines().next().unwrap_or_default()
        ),
        Outcome::NotAdmitted(_) => format!("\"{id}\" in [not-admitted] ids"),
        Outcome::Skipped(r) => format!("[skipped] \"{id}\" = {{ reason = {r:?} }}"),
        Outcome::Agrees | Outcome::Fails(_) => String::new(),
    }
}

/// The pair's outcomes against its expectations (`expect/<from>-<to>.toml`):
///
/// - a failure is an error (never listed);
/// - each probe that does not agree must be listed in the section of its outcome ("add <id> to
///   …"), a decline with a construct containing its `declines`, a target error with a text
///   containing its `error`;
/// - a listed probe that agrees is an error ("remove <id> …").
///
/// The listing itself is checked by `common::ratchet_gated` (a probe that does not agree is a
/// known failure of section `expect`, each listed probe one with an `accepted difference:`
/// reason, so none counts toward its gate).
pub fn gate(
    pair: &PairConfig,
    outcomes: &[(String, Outcome)],
    exp: &Expectations,
) -> Result<(), String> {
    gate_as(pair, outcomes, exp, false)
}

/// [`gate`]; with `translation_only` (outcomes of [`run_pair`] without a target), a probe listed
/// under `[target-error]` that agrees is accepted: its target error shows only on the target,
/// which did not run (as the old offline check accepted `hana-error` probes).
///
/// `[target-error]` is accepted under trex's topology only, where the target's error is the
/// value check Exact writes for trex's fallback; on a native pair an error of the target where
/// the source returns rows is a wrong translation, so it fails and no entry may list one.
pub fn gate_as(
    pair: &PairConfig,
    outcomes: &[(String, Outcome)],
    exp: &Expectations,
    translation_only: bool,
) -> Result<(), String> {
    let file = expect_file(pair);
    let mut problems: Vec<String> = Vec::new();
    let listed: BTreeMap<&str, &str> = exp.listed().into_iter().collect();
    let native = pair.topology == Topology::Native;
    if native {
        for id in exp.target_error.keys() {
            problems.push(format!(
                "{id}: {file} lists it under [target-error], which a native pair never accepts"
            ));
        }
    }
    for (id, outcome) in outcomes {
        if let (true, Outcome::TargetError(e)) = (native, outcome) {
            problems.push(format!(
                "FAILED {id}: {} raises an error the source does not: {}",
                display(pair.to),
                e.lines().next().unwrap_or_default()
            ));
            continue;
        }
        if let Outcome::Fails(why) = outcome {
            problems.push(format!(
                "FAILED {id}: {}",
                why.lines().next().unwrap_or_default()
            ));
            continue;
        }
        let (Some(section), Some(&listed_in)) = (section_of(outcome), listed.get(id.as_str()))
        else {
            continue;
        };
        if section != listed_in {
            problems.push(format!(
                "{id}: {file} lists it under [{listed_in}]; it is {}",
                entry(id, outcome)
            ));
            continue;
        }
        match outcome {
            Outcome::Declines(construct) => {
                let want = &exp.unsupported[id.as_str()].declines;
                if !construct.contains(want.as_str()) {
                    problems.push(format!(
                        "{id}: declined as {construct:?}, not as {file}'s {want:?}"
                    ));
                }
            }
            Outcome::TargetError(e) => {
                let want = &exp.target_error[id.as_str()].error;
                if !e.contains(want.as_str()) {
                    problems.push(format!(
                        "{id}: {} error {e:?}, not {file}'s {want:?}",
                        display(pair.to)
                    ));
                }
            }
            _ => {}
        }
    }
    let ratcheted: Vec<(String, Outcome)> = outcomes
        .iter()
        .filter(|(id, o)| {
            !(translation_only
                && *o == Outcome::Agrees
                && exp.target_error.contains_key(id.as_str()))
        })
        .cloned()
        .collect();
    problems.extend(ratchet(pair, &ratcheted, exp, &file));
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "pair {}: {} problems with {file}:\n{}",
            pair.name(),
            problems.len(),
            problems.join("\n")
        ))
    }
}

/// `common::ratchet_gated` over the outcomes that are not failures: each listed probe is a
/// known failure; its messages in the terms of the expectation file.
fn ratchet(
    pair: &PairConfig,
    outcomes: &[(String, Outcome)],
    exp: &Expectations,
    file: &str,
) -> Vec<String> {
    const SECTION: &str = "expect";
    let mut known = toml::Table::new();
    for (id, section) in exp.listed() {
        let mut e = toml::Table::new();
        e.insert(
            "reason".to_string(),
            toml::Value::String(format!(
                "accepted difference: listed in [{section}] of {file}"
            )),
        );
        known.insert(id.to_string(), toml::Value::Table(e));
    }
    let mut doc = toml::Table::new();
    doc.insert(SECTION.to_string(), toml::Value::Table(known));
    // Unique within the process (gates of one pair may run in parallel threads) and across.
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "sqlrender-probes-{}-{}-{}-{n}.toml",
        std::process::id(),
        pair.from.slug(),
        pair.to.slug()
    ));
    let written = toml::to_string(&doc)
        .map_err(|e| e.to_string())
        .and_then(|text| std::fs::write(&path, text).map_err(|e| format!("{path:?}: {e}")));
    if let Err(e) = written {
        return vec![format!("the ratchet's file: {e}")];
    }
    let results: Vec<(String, String, bool)> = outcomes
        .iter()
        .filter(|(_, o)| !matches!(o, Outcome::Fails(_)))
        .map(|(id, o)| (id.clone(), pair.name(), *o == Outcome::Agrees))
        .collect();
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        super::super::ratchet_gated(SECTION, &results, &path)
    }));
    let _ = std::fs::remove_file(&path);
    let Err(payload) = run else {
        return Vec::new();
    };
    let message = payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| "the ratchet failed".to_string());
    let outcome_of = |id: &str| outcomes.iter().find(|(i, _)| i == id).map(|(_, o)| o);
    message
        .lines()
        .filter(|l| !(l.starts_with('[') && l.ends_with("ratchet violations:")))
        .map(|l| {
            if let Some(id) = l
                .strip_prefix("FAIL ")
                .and_then(|r| r.strip_suffix(": not in known failures"))
            {
                match outcome_of(id) {
                    Some(o) => format!("add {id} to {file}: {}", entry(id, o)),
                    None => format!("add {id} to {file}"),
                }
            } else if let Some(id) = l
                .strip_prefix("remove ")
                .and_then(|r| r.strip_suffix(" from known failures: it passes now"))
            {
                format!("remove {id} from {file}: it agrees now")
            } else {
                l.to_string()
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Report

/// The report word of an outcome (those of the old DuckDB to HANA report for that pair).
fn word(pair: &PairConfig, outcome: &Outcome) -> String {
    match outcome {
        Outcome::Agrees => "agrees".into(),
        Outcome::Declines(_) => "unsupported".into(),
        Outcome::TargetError(_) => format!("{}-error", pair.to.slug()),
        Outcome::NotAdmitted(_) => "not-admitted".into(),
        Outcome::Fails(_) => "FAILED".into(),
        Outcome::Skipped(_) => "skipped".into(),
    }
}

/// The report's detail of an outcome: a decline's construct too, so that a run's log gives
/// each `declines` of its expectation file.
fn detail(outcome: &Outcome) -> &str {
    match outcome {
        Outcome::Agrees => "",
        Outcome::Declines(s) => s,
        Outcome::TargetError(s) | Outcome::NotAdmitted(s) | Outcome::Fails(s) => s,
        Outcome::Skipped(s) => s,
    }
}

/// The report of a pair's outcomes, and its job summary table: the headline
/// `pair <from>><to>: N probes, a agree, d decline, e target-error, n not-admitted, f fail,
/// s skipped` (then `note`), and a line `  <word> <id>  <detail>` per probe.
pub fn report_text(
    pair: &PairConfig,
    outcomes: &[(String, Outcome)],
    note: &str,
) -> (String, String) {
    let count = |f: fn(&Outcome) -> bool| outcomes.iter().filter(|(_, o)| f(o)).count();
    let headline = format!(
        "pair {}: {} probes, {} agree, {} decline, {} target-error, {} not-admitted, {} fail, \
         {} skipped{note}",
        pair.name(),
        outcomes.len(),
        count(|o| matches!(o, Outcome::Agrees)),
        count(|o| matches!(o, Outcome::Declines(_))),
        count(|o| matches!(o, Outcome::TargetError(_))),
        count(|o| matches!(o, Outcome::NotAdmitted(_))),
        count(|o| matches!(o, Outcome::Fails(_))),
        count(|o| matches!(o, Outcome::Skipped(_))),
    );
    let mut text = format!("{headline}\n");
    let mut summary = format!("## {headline}\n\n| probe | outcome |\n|---|---|\n");
    for (id, outcome) in outcomes {
        let (word, detail) = (word(pair, outcome), detail(outcome));
        let _ = writeln!(text, "  {word:<11} {id}  {detail}");
        let first = detail.lines().next().unwrap_or("").replace('|', "\\|");
        let _ = writeln!(summary, "| `{id}` | {word} {first} |");
    }
    (text, summary)
}

/// Prints the report of a pair's outcomes (see [`report_text`]) in one piece, and appends its
/// table to the file `PROBE_SUMMARY` names, if set.
pub fn report(pair: &PairConfig, outcomes: &[(String, Outcome)]) {
    report_as(pair, outcomes, "");
}

/// [`report`] with `note` after the headline's counts (` (translation only)` offline).
pub fn report_as(pair: &PairConfig, outcomes: &[(String, Outcome)], note: &str) {
    let (text, summary) = report_text(pair, outcomes, note);
    println!("{text}");
    if let Some(path) = std::env::var_os("PROBE_SUMMARY").filter(|p| !p.is_empty()) {
        use std::io::Write as _;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap_or_else(|e| panic!("PROBE_SUMMARY: {e}"));
        f.write_all(summary.as_bytes()).unwrap();
        f.write_all(b"\n").unwrap();
    }
}
