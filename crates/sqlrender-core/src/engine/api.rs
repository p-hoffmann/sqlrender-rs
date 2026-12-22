//! The any-to-any entry point: [`translate`] and [`capabilities`], planned from the engine
//! table (`ast::engines`) and run by the staged pipeline (`ast::pipeline`).

use super::capabilities::{constructs, Capabilities, Support};
use super::types::{views, NType, View};
use super::{Engine, Mode, ParamStyle, ParamValue};
use crate::ast::engines;
use crate::ast::pipeline::{self, PreservingRoute};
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
    /// Read by [`Mode::Exact`] only: another mode declines a non-empty list (HANA input's
    /// parameter types are SqlRender's `param_types`, in [`Options::sqlrender`]).
    pub params: Vec<NType>,
    /// How parameters are written in the output. The only parameter style a translation
    /// reads: [`TranslateOptions::param_style`] is not. A route that cannot write it declines
    /// ([`Mode::Exact`] writes the styles the target reads: `?`, and `$n` numbered in order of
    /// appearance where the target has them; polyglot's `Preserving` route declines input with
    /// a parameter).
    pub param_style: ParamStyle,
    /// How the result's columns are named.
    pub output: OutputNames,
    /// What `Exact` does with what it cannot prove.
    pub fallback: Fallback,
    /// SqlRender's options: the session id and temp emulation schema of `Compatible` mode,
    /// and, for HANA input, the schema placeholders, upsert keys and the types of HANA's `?`
    /// parameters ([`TranslateOptions::param_types`]). Its `param_style` is not read (see
    /// [`Options::param_style`]). polyglot's `Preserving` route declines any other option set
    /// here; [`Mode::Exact`] does not read them.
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
fn join_statements(statements: &[String], terminated: bool) -> String {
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
    /// The type the source engine sees, where the caller knows it (the source's own table of
    /// the same name: [`column_type`] of its type name); `None`: the one the [`Options::view`]
    /// gives. Under a view other than [`views::NATIVE`] an `Exact` translation declines a
    /// table with a column that has one: it reads every column through the view. Under
    /// [`views::NATIVE`], `None` takes the source's column to have the target's type; the
    /// HANA to DuckDB probes prove the pair with every source type given.
    pub source_type: Option<NType>,
}

/// `engine`'s type of a column whose type is named `name` in its catalog (HANA's
/// `DATA_TYPE_NAME`, DuckDB's `data_type`), for [`Column::source_type`]; `None` for an engine
/// whose semantics are not known.
pub fn column_type(engine: Engine, name: &str) -> Option<NType> {
    engines::profile(engine)
        .semantics
        .map(|semantics| (semantics.column_type)(name))
}

/// The modes `from` → `to` has, as [`translate`] routes them, and how the pair's derived
/// rules judge a fixed list of constructs (empty for a pair without semantics on both
/// sides).
pub fn capabilities(from: Engine, to: Engine) -> Capabilities {
    Capabilities {
        compatible: cfg!(feature = "sqlrender")
            && engines::route(from, to, Some(Mode::Compatible)).is_ok(),
        preserving: match pipeline::preserving_route(from, to) {
            Some(PreservingRoute::Verified) => Support::Verified,
            Some(PreservingRoute::Polyglot { .. }) => Support::Polyglot,
            None => Support::No,
        },
        exact: cfg!(feature = "duckdb-to-hana")
            && engines::route(from, to, Some(Mode::Exact)).is_ok(),
        constructs: constructs(from, to),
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
///   [`OutputNames::Positional`]; HANA to DuckDB with [`views::NATIVE`],
///   [`OutputNames::AsWritten`] and the source types in the catalog; other options are
///   `Unsupported`). Without [`Options::catalog`] it runs `Preserving` where the pair has a
///   `Preserving` route, else it is the source's `Unsupported` error. A pair
///   without a proven translation is `Unsupported`
///   (`"<from> to <to> has no proven semantics (Exact)"`), and what the proven translation
///   declines stays declined, unless [`Options::fallback`] is [`Fallback::Preserving`] and
///   the pair has a `Preserving` route: then that runs. [`Translated::mode`] is the mode
///   that ran.
///
/// An option the route that runs cannot honour is [`TranslateError::Unsupported`], naming the
/// option, never ignored: [`Options::params`] outside `Exact`, `Options::sqlrender` and input
/// with a parameter on polyglot's `Preserving` route, an [`Options::param_style`] the target
/// does not read in `Exact`.
pub fn translate(
    sql: &str,
    from: Engine,
    to: Engine,
    opts: &Options<'_>,
) -> Result<Translated, TranslateError> {
    let plan = pipeline::plan(from, to, opts.mode, opts)?;
    let result = pipeline::run(sql, &plan, opts);
    // What the proven translation declines runs `Preserving` where the caller asks and the
    // pair has a route.
    let declined = matches!(result, Err(TranslateError::Unsupported { .. }));
    if declined && plan.mode == Mode::Exact && opts.fallback == Fallback::Preserving {
        if let Some(route) = pipeline::preserving_route(from, to) {
            let plan = pipeline::preserving(route, from, to, opts)?;
            return pipeline::run(sql, &plan, opts);
        }
    }
    result
}
