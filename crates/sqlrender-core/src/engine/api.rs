//! The any-to-any entry point: [`translate`] and [`capabilities`], routed through the engine
//! table (`ast::engines`) to the existing paths.

use super::types::{views, NType, View};
use super::{Engine, Mode, ParamStyle, ParamValue};
use crate::ast::engines;
use crate::error::TranslateError;
#[cfg(feature = "sqlrender")]
use crate::options::TranslateOptions;

/// How the columns of an `Exact` translation's result are named.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum OutputNames {
    /// `"c1"` … `"cN"`, in order, with `*` and `t.*` expanded from the catalog: the caller reads
    /// the result by position.
    Positional,
    /// As the statement names them.
    #[default]
    AsWritten,
}

/// What an `Exact` translation does with what it cannot prove.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Fallback {
    /// Decline it: [`TranslateError::Unsupported`].
    #[default]
    Decline,
    /// Translate it in [`Mode::Preserving`] where the pair has a `Preserving` route
    /// ([`Translated::mode`] says so); decline it otherwise.
    Preserving,
}

/// How the source's names reach the target's catalog.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct NameScope {
    /// The name the target database is attached under in the source (`h` in DuckDB's
    /// `h.cdm.person`); `None`: no three-part name resolves.
    pub catalog_alias: Option<String>,
    /// The schema a one-part table name is in, and the catalog a two-part name is in (the
    /// source session's default); `None`: such names do not resolve.
    pub default_schema: Option<String>,
}

/// How [`translate`] translates.
#[derive(Clone)]
pub struct Options<'a> {
    /// The mode.
    pub mode: Mode,
    /// The target's catalog, which [`Mode::Exact`] needs. Without one, `Exact` runs as
    /// [`Mode::Preserving`] where the pair has a `Preserving` route.
    pub catalog: Option<&'a dyn Catalog>,
    /// How the source engine sees the catalog's columns ([`views`]).
    pub view: &'static View,
    /// How the source's names reach the catalog.
    pub names: NameScope,
    /// The source type of each positional parameter (`$1`, `?1`, …), in order; empty: none.
    pub params: Vec<NType>,
    /// How parameters are written in the output. The only parameter style a translation
    /// reads: [`TranslateOptions::param_style`] is not.
    pub param_style: ParamStyle,
    /// How the result's columns are named.
    pub output: OutputNames,
    /// What `Exact` does with what it cannot prove.
    pub fallback: Fallback,
    /// SqlRender's options: the session id and temp emulation schema of `Compatible` mode,
    /// and, for HANA input, the schema placeholders, upsert keys and the types of HANA's `?`
    /// parameters ([`TranslateOptions::param_types`]). Its `param_style` is not read (see
    /// [`Options::param_style`]).
    #[cfg(feature = "sqlrender")]
    pub sqlrender: TranslateOptions,
}

impl Default for Options<'_> {
    /// `Preserving`, no catalog, the [`views::NATIVE`] view, no names, no parameters,
    /// [`ParamStyle::Question`], names as written, [`Fallback::Decline`].
    fn default() -> Self {
        Options {
            mode: Mode::Preserving,
            catalog: None,
            view: &views::NATIVE,
            names: NameScope::default(),
            params: Vec::new(),
            param_style: ParamStyle::default(),
            output: OutputNames::default(),
            fallback: Fallback::default(),
            #[cfg(feature = "sqlrender")]
            sqlrender: TranslateOptions::default(),
        }
    }
}

#[cfg(feature = "sqlrender")]
impl Options<'_> {
    /// [`Mode::Compatible`] with SqlRender's options `o` (its `param_style` too).
    pub fn compatible(o: TranslateOptions) -> Self {
        Options {
            mode: Mode::Compatible,
            param_style: o.param_style,
            sqlrender: o,
            ..Options::default()
        }
    }

    /// [`Mode::Preserving`] with SqlRender's options `o` (its `param_style` too).
    pub fn preserving(o: TranslateOptions) -> Self {
        Options {
            mode: Mode::Preserving,
            param_style: o.param_style,
            sqlrender: o,
            ..Options::default()
        }
    }
}

/// A translation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Translated {
    /// The target's statements, each without the `;` that ends it.
    pub statements: Vec<String>,
    /// Whether the text [`Translated::joined`] gives ends in `;`.
    pub terminated: bool,
    /// For each parameter marker of the output, in order, the index of the input parameter
    /// it binds (`$1` is 0). Filled by `Exact` mode only; empty otherwise.
    pub binds: Vec<usize>,
    /// What the parameters' values must be for the translation to hold (`Exact` mode; no
    /// rules otherwise).
    pub admits: Admission,
    /// The number of result columns, where the translation knows it (`Exact` mode).
    pub columns: Option<usize>,
    /// The mode the translation ran in: [`Mode::Preserving`] where an `Exact` call ran
    /// `Preserving` (no catalog, or [`Fallback::Preserving`]).
    pub mode: Mode,
}

impl Translated {
    /// The statements as one text: joined with `;\n`, ending in `;` iff
    /// [`Translated::terminated`] (as `crate::translate` joins them).
    pub fn joined(&self) -> String {
        join_statements(&self.statements, self.terminated)
    }
}

/// `statements` joined with `;\n`, with a final `;` iff `terminated`.
pub(crate) fn join_statements(statements: &[String], terminated: bool) -> String {
    let mut joined = statements.join(";\n");
    if terminated {
        joined.push(';');
    }
    joined
}

/// What a translation requires of its parameters' values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Admission {
    /// One rule per parameter the caller gave ([`Options::params`]), in order.
    pub rules: Vec<ValueRule>,
}

impl Admission {
    /// Whether the translation holds with `values` bound (one per parameter, in order: `$1`
    /// first). Each value of a used parameter must be `NULL` or of its rule's type (a text for
    /// a text type, an integer within an integer type's range), a text of at most
    /// [`ValueRule::max_text_units`] UTF-16 code units, and ASCII where [`ValueRule::ascii`]
    /// says so; a used parameter of any other type admits nothing. Where it is false, the
    /// statement must run on the source engine.
    ///
    /// The caller MUST call this with the values of every execution, before binding them.
    pub fn admits(&self, values: &[ParamValue<'_>]) -> bool {
        values.len() == self.rules.len()
            && self
                .rules
                .iter()
                .zip(values)
                .all(|(rule, value)| !rule.used || rule.admits(*value))
    }
}

/// What a translation requires of the value of one parameter.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ValueRule {
    /// The parameter's type.
    pub ty: NType,
    /// Whether the statement uses the parameter (binds it at least once).
    pub used: bool,
    /// Whether a text value must be ASCII.
    pub ascii: bool,
    /// The longest text value, in UTF-16 code units; `None`: no limit.
    pub max_text_units: Option<u32>,
}

impl ValueRule {
    /// Whether `value` meets the rule (`used` aside).
    fn admits(&self, value: ParamValue<'_>) -> bool {
        match (&self.ty, value) {
            (NType::Text { .. } | NType::Int { .. }, ParamValue::Null) => true,
            (NType::Text { .. }, ParamValue::Text(s)) => {
                self.max_text_units
                    .is_none_or(|max| s.encode_utf16().count() <= max as usize)
                    && (!self.ascii || s.is_ascii())
            }
            (&NType::Int { bits, signed }, ParamValue::Integer(n)) => int_fits(n, bits, signed),
            _ => false,
        }
    }
}

/// Whether `n` is a value of an integer type of `bits` bits.
fn int_fits(n: i64, bits: u8, signed: bool) -> bool {
    // Every `i64` is a value of a signed type of 64 bits or more.
    let bits = u32::from(bits.clamp(1, 64));
    let n = i128::from(n);
    if signed {
        let half = 1i128 << (bits - 1);
        (-half..half).contains(&n)
    } else {
        (0..1i128 << bits).contains(&n)
    }
}

/// The target's catalog, as the source engine binds names to it.
pub trait Catalog {
    /// The target's exact spelling of the schema the source binds `name` to, or `None` if it
    /// binds none.
    fn schema(&self, name: &str) -> Option<String>;
    /// The table the source binds `name` to in `schema` (as [`Catalog::schema`] spells it),
    /// with its columns in declared order; `None` if it binds none.
    fn table(&self, schema: &str, name: &str) -> Option<Table>;
}

/// A table of a [`Catalog`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    /// The table's name as the target spells it.
    pub name: String,
    /// Its columns, in declared order.
    pub columns: Vec<Column>,
}

/// A column of a [`Table`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    /// The column's name as the target spells it.
    pub name: String,
    /// The target's name of the column's type (HANA: `DATA_TYPE_NAME`, such as `INTEGER` or
    /// `NVARCHAR`).
    pub target_type: String,
    /// The type the source engine sees, where the caller knows it; `None`: the one the
    /// [`Options::view`] gives. An `Exact` translation declines a table with a column that has
    /// one: it reads every column through the view.
    pub source_type: Option<NType>,
}

/// Which modes a pair of engines has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    /// Whether [`Mode::Compatible`] translates (OHDSI SQL to a SqlRender dialect).
    pub compatible: bool,
    /// How [`Mode::Preserving`] translates.
    pub preserving: Support,
    /// Whether [`Mode::Exact`] translates (with a catalog).
    pub exact: bool,
}

/// How a pair translates in [`Mode::Preserving`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Support {
    /// Through mappings verified on both engines.
    Verified,
    /// Through polyglot's transpilation, which raises on the constructs it knows the target
    /// lacks but proves nothing.
    Polyglot,
    /// Not at all.
    No,
}

/// The modes `from` → `to` has, as [`translate`] routes them.
pub fn capabilities(from: Engine, to: Engine) -> Capabilities {
    Capabilities {
        compatible: cfg!(feature = "sqlrender")
            && engines::route(from, to, Some(Mode::Compatible)).is_ok(),
        preserving: match preserving_route(from, to) {
            Some(PreservingRoute::Verified) => Support::Verified,
            Some(PreservingRoute::Polyglot { .. }) => Support::Polyglot,
            None => Support::No,
        },
        exact: cfg!(feature = "duckdb-to-hana")
            && engines::route(from, to, Some(Mode::Exact)).is_ok(),
    }
}

/// Translates `sql`, `from`'s SQL, into `to`'s in `opts.mode`.
///
/// - [`Mode::Compatible`] reads OHDSI SQL only (`from` [`Engine::SqlServer`]): exactly
///   `crate::translate(sql, to, …)`. Another source is [`TranslateError::Unsupported`]
///   (`"Compatible mode (SqlRender) reads OHDSI SQL only"`).
/// - [`Mode::Preserving`] runs the source's verified mappings for `to` (HANA to PostgreSQL,
///   DuckDB and TrexDB: exactly `crate::translate_from`, which also declines HANA input to
///   any other target, statement by statement); for another pair whose engines both have a
///   polyglot dialect, and whose source has nothing to protect from a reader (not HANA, not
///   OHDSI SQL), polyglot's transpilation with unsupported constructs raised
///   ([`Support::Polyglot`]). HANA output comes only from `Exact`: any other pair is the
///   source's `Unsupported` error.
/// - [`Mode::Exact`] runs the pair's proven translation (DuckDB to HANA: exactly
///   `crate::translate_duckdb_to_hana_with_params` with [`views::TREX_HANA_SCAN`] and
///   [`OutputNames::Positional`]). Without [`Options::catalog`] it runs `Preserving` where the
///   pair has a `Preserving` route, else it is the source's `Unsupported` error. A pair
///   without a proven translation is `Unsupported`
///   (`"<from> to <to> has no proven semantics (Exact)"`), and what the proven translation
///   declines stays declined, unless [`Options::fallback`] is [`Fallback::Preserving`] and
///   the pair has a `Preserving` route: then that runs. [`Translated::mode`] is the mode
///   that ran.
pub fn translate(
    sql: &str,
    from: Engine,
    to: Engine,
    opts: &Options<'_>,
) -> Result<Translated, TranslateError> {
    match opts.mode {
        Mode::Compatible => {
            if engines::source_side(from).is_some_and(|side| side.compatible_reader.is_some()) {
                run_compatible(sql, to, opts)
            } else {
                Err(unsupported(
                    "Compatible mode (SqlRender) reads OHDSI SQL only",
                    to,
                ))
            }
        }
        Mode::Preserving => match preserving_route(from, to) {
            Some(route) => run_preserving(route, sql, from, to, opts),
            // A source with verified targets declines each statement for another target
            // itself, as `crate::translate_from` does (blank input still translates, and the
            // options are checked first); its SQL never goes to plain polyglot.
            None if engines::source_side(from)
                .is_some_and(|side| matches!(side.preserving_to, engines::Targets::Only(_))) =>
            {
                run_preserving(PreservingRoute::Verified, sql, from, to, opts)
            }
            None => Err(engines::no_route(from, to)),
        },
        Mode::Exact => exact(sql, from, to, opts),
    }
}

/// [`Mode::Exact`]: the proven translation, or `Preserving` as [`translate`] says.
fn exact(
    sql: &str,
    from: Engine,
    to: Engine,
    opts: &Options<'_>,
) -> Result<Translated, TranslateError> {
    let preserving = preserving_route(from, to);
    let Some(catalog) = opts.catalog else {
        return match preserving {
            Some(route) => run_preserving(route, sql, from, to, opts),
            None => Err(engines::no_route(from, to)),
        };
    };
    let fallback = match (opts.fallback, preserving) {
        (Fallback::Preserving, Some(route)) => Some(route),
        _ => None,
    };
    if engines::route(from, to, Some(Mode::Exact)).is_err() {
        return match fallback {
            Some(route) => run_preserving(route, sql, from, to, opts),
            None => Err(unsupported(
                format!(
                    "{} to {} has no proven semantics (Exact)",
                    engines::profile(from).display,
                    engines::profile(to).display
                ),
                to,
            )),
        };
    }
    match (run_exact(sql, from, to, catalog, opts), fallback) {
        (Err(TranslateError::Unsupported { .. }), Some(route)) => {
            run_preserving(route, sql, from, to, opts)
        }
        (result, _) => result,
    }
}

/// How a pair translates in `Preserving` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "sqlrender"), allow(dead_code))] // no Preserving route without it
enum PreservingRoute {
    /// The source side's verified mappings (`ast::engines::route`).
    Verified,
    /// polyglot's transpilation from `read` to `write`.
    Polyglot {
        read: polyglot_sql::DialectType,
        write: polyglot_sql::DialectType,
    },
}

/// The pair's `Preserving` route: the verified one, else polyglot's for two engines with a
/// polyglot dialect each, never to HANA, and never from a source whose SQL needs protecting
/// before a reader sees it (HANA's `?` and `$$NAME$$`, OHDSI SQL's `@parameters`).
#[cfg(feature = "sqlrender")]
fn preserving_route(from: Engine, to: Engine) -> Option<PreservingRoute> {
    if engines::route(from, to, Some(Mode::Preserving)).is_ok() {
        return Some(PreservingRoute::Verified);
    }
    // HANA output comes only from Exact or the verified paths.
    if to == Engine::Hana {
        return None;
    }
    // Plain polyglot only for a source without a side, or one with nothing to protect
    // (DuckDB); HANA and SQL Server (OHDSI SQL) input goes through their own paths only.
    if engines::source_side(from).is_some_and(|side| side.protect != engines::Protect::None) {
        return None;
    }
    Some(PreservingRoute::Polyglot {
        read: polyglot_dialect(from)?,
        write: polyglot_dialect(to)?,
    })
}

/// Without the `sqlrender` feature there is no `Preserving` route.
#[cfg(not(feature = "sqlrender"))]
fn preserving_route(_from: Engine, _to: Engine) -> Option<PreservingRoute> {
    None
}

/// The polyglot dialect that is `e`'s own: its profile's, but for the engines SqlRender writes
/// through another engine's dialect (Impala, Netezza, IRIS).
#[cfg(feature = "sqlrender")]
fn polyglot_dialect(e: Engine) -> Option<polyglot_sql::DialectType> {
    match e {
        Engine::Impala | Engine::Netezza | Engine::Iris => None,
        _ => Some(engines::profile(e).base),
    }
}

/// [`Mode::Compatible`]: the SqlRender pipeline, as `crate::translate` runs it.
#[cfg(feature = "sqlrender")]
fn run_compatible(sql: &str, to: Engine, opts: &Options<'_>) -> Result<Translated, TranslateError> {
    let (statements, terminated) =
        crate::translate::compatible_statements(sql, to, &sqlrender_options(opts))?;
    Ok(untyped(statements, terminated, Mode::Compatible))
}

/// Without the `sqlrender` feature there is no `Compatible` mode.
#[cfg(not(feature = "sqlrender"))]
fn run_compatible(
    _sql: &str,
    to: Engine,
    _opts: &Options<'_>,
) -> Result<Translated, TranslateError> {
    Err(unsupported(
        "Compatible mode (built without the sqlrender feature)",
        to,
    ))
}

/// [`Mode::Preserving`] through `route`.
#[cfg(feature = "sqlrender")]
fn run_preserving(
    route: PreservingRoute,
    sql: &str,
    from: Engine,
    to: Engine,
    opts: &Options<'_>,
) -> Result<Translated, TranslateError> {
    let (statements, terminated) = match route {
        PreservingRoute::Verified => {
            crate::translate::preserving_statements(from, sql, to, &sqlrender_options(opts))?
        }
        PreservingRoute::Polyglot { read, write } => (
            crate::ast::transpile_plain(sql, read, write, to.name())?,
            sql.trim_end().ends_with(';'),
        ),
    };
    Ok(untyped(statements, terminated, Mode::Preserving))
}

/// Without the `sqlrender` feature there is no `Preserving` route.
#[cfg(not(feature = "sqlrender"))]
fn run_preserving(
    _route: PreservingRoute,
    _sql: &str,
    from: Engine,
    to: Engine,
    _opts: &Options<'_>,
) -> Result<Translated, TranslateError> {
    Err(engines::no_route(from, to))
}

/// SqlRender's options of `opts`, with `opts.param_style`.
#[cfg(feature = "sqlrender")]
fn sqlrender_options(opts: &Options<'_>) -> TranslateOptions {
    TranslateOptions {
        param_style: opts.param_style,
        ..opts.sqlrender.clone()
    }
}

/// A translation without binds, rules or a column count.
#[cfg(feature = "sqlrender")]
fn untyped(statements: Vec<String>, terminated: bool, mode: Mode) -> Translated {
    Translated {
        statements,
        terminated,
        binds: Vec::new(),
        admits: Admission::default(),
        columns: None,
        mode,
    }
}

/// [`Mode::Exact`] for a pair with a proven translation: DuckDB over HANA, through trex's
/// HANA scan.
#[cfg(feature = "duckdb-to-hana")]
fn run_exact(
    sql: &str,
    from: Engine,
    to: Engine,
    catalog: &dyn Catalog,
    opts: &Options<'_>,
) -> Result<Translated, TranslateError> {
    use crate::ast::duckdb_to_hana::{self, DuckDbParamType};
    debug_assert_eq!(
        (engines::profile(from).engine, to),
        (Engine::DuckDb, Engine::Hana)
    );
    if opts.view.name != views::TREX_HANA_SCAN.name {
        return Err(unsupported(
            format!(
                "DuckDB reading HANA through the {} view (Exact is proven for {} only)",
                opts.view.name,
                views::TREX_HANA_SCAN.name
            ),
            to,
        ));
    }
    if opts.output != OutputNames::Positional {
        return Err(unsupported(
            "DuckDB to HANA with output names as written (Exact names them c1 … cN)",
            to,
        ));
    }
    let params: Vec<DuckDbParamType> = opts.params.iter().cloned().map(Into::into).collect();
    let scan = ScanCatalog {
        catalog,
        typed: std::cell::Cell::new(false),
    };
    let names = &opts.names;
    let result = crate::translate::guarded(std::panic::AssertUnwindSafe(|| {
        duckdb_to_hana::translate(
            sql,
            names.catalog_alias.as_deref().unwrap_or(""),
            names.default_schema.as_deref(),
            &scan,
            &params,
        )
    }))?;
    if scan.typed.get() {
        return Err(unsupported(
            "a catalog column with its own source type (Exact reads every column through the view)",
            to,
        ));
    }
    let pushdown = result?;
    Ok(Translated {
        statements: vec![pushdown.sql],
        terminated: false,
        binds: pushdown.binds,
        admits: Admission {
            rules: pushdown.params.iter().map(ValueRule::from).collect(),
        },
        columns: Some(pushdown.columns),
        mode: Mode::Exact,
    })
}

/// Without the `duckdb-to-hana` feature no pair has a proven translation.
#[cfg(not(feature = "duckdb-to-hana"))]
fn run_exact(
    _sql: &str,
    from: Engine,
    to: Engine,
    _catalog: &dyn Catalog,
    _opts: &Options<'_>,
) -> Result<Translated, TranslateError> {
    Err(engines::no_route(from, to))
}

/// A [`Catalog`] as the DuckDB → HANA translation reads it: each column of the HANA type the
/// catalog gives, seen through trex's scan. A table with a column of its own source type is
/// not found, and `typed` is set.
#[cfg(feature = "duckdb-to-hana")]
struct ScanCatalog<'a> {
    catalog: &'a dyn Catalog,
    typed: std::cell::Cell<bool>,
}

#[cfg(feature = "duckdb-to-hana")]
impl crate::ast::duckdb_to_hana::HanaCatalog for ScanCatalog<'_> {
    fn schema(&self, name: &str) -> Option<String> {
        self.catalog.schema(name)
    }

    fn table(&self, schema: &str, name: &str) -> Option<crate::ast::duckdb_to_hana::HanaTable> {
        use crate::ast::duckdb_to_hana::{HanaColumn, HanaTable};
        let table = self.catalog.table(schema, name)?;
        if table.columns.iter().any(|c| c.source_type.is_some()) {
            self.typed.set(true);
            return None;
        }
        Some(HanaTable {
            name: table.name,
            columns: table
                .columns
                .into_iter()
                .map(|c| HanaColumn {
                    name: c.name,
                    data_type: c.target_type,
                })
                .collect(),
        })
    }
}

/// `Unsupported` `construct`, naming `to`.
fn unsupported(construct: impl Into<String>, to: Engine) -> TranslateError {
    TranslateError::Unsupported {
        construct: construct.into(),
        target: to.name().to_string(),
    }
}
