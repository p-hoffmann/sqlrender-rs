//! Everything that touches polyglot-sql types. The rest of the crate sees strings only.
//!
//! # How the OHDSI pipeline hooks into polyglot
//!
//! `translate_statement` calls polyglot's own `transpile_by_name(stmt, "ohdsi", target)`, so
//! every source- and target-aware rewrite polyglot does for tsql → target still applies.
//! There are two hook points, both custom polyglot dialects (see [`ohdsi_dialect`]):
//!
//! 1. **Source side.** `"ohdsi"` is a read dialect based on T-SQL whose whole-tree
//!    `preprocess_fn` first runs the per-target *source* transforms on the freshly parsed
//!    T-SQL AST and then hands the tree to polyglot's built-in T-SQL source transform. Most
//!    OHDSI rules live here: they see T-SQL as written (`DATEADD(day, 1, a)` is still a call).
//! 2. **Target side.** `"ohdsi-duckdb"`, `"ohdsi-postgresql"`, … (one per
//!    [`engines::TargetSide`]) are write dialects based on the built-in ones. Their
//!    `preprocess_fn` runs polyglot's
//!    built-in target transform and then the per-target *target* transforms, so these see the
//!    tree exactly as the generator will. They exist for output polyglot's tsql → target pass
//!    would otherwise rewrite again (e.g. it turns `CEILING` into `CEIL` and adds
//!    `NULLS FIRST` to every `ORDER BY`). The write dialects also adjust a few generator
//!    settings to SqlRender's spelling, e.g. function names keep the case they are written in.
//!
//! Before either, the target's text transforms rewrite what polyglot cannot parse (dbplyr's
//! `...1` names), the T-SQL family passes an `IF <condition> <statement>` polyglot cannot
//! parse through with its statement translated (see [`transforms::tsql::conditional`]), and a
//! statement the target needs as several statements (DuckDB's one change per `ALTER TABLE`)
//! is expanded on its parse tree and each part translated on its own (see
//! [`transforms::expand`]).
//!
//! SAP HANA input (`translate_from(sql, "hana", …)`) takes another path, without either hook's
//! transforms: polyglot's own HANA reader, then the target's write dialect (see
//! [`hana_dialect`]).
//!
//! Which transforms run, and through which write dialect, is the target's
//! [`engines::TargetSide`]; targets that share a profile (trexdb and duckdb; sql server, pdw
//! and synapse; sqlite and sqlite extended) are told apart through `TransformCtx::target`.
//!
//! The per-call [`TransformCtx`] and [`Pipeline`] reach both hooks through a thread-local set
//! for the duration of the call.
//!
//! # The polyglot contract
//!
//! The pipeline relies on polyglot-sql behaviour that is not part of its documented API.
//! polyglot is pinned to an exact version (`=0.14.4`), built from the patch-queue fork
//! (`[patch.crates-io]` in the workspace `Cargo.toml`); before upgrading, re-check every item
//! below. The unit tests named after each rule, the golden fixtures and `tests/leak.rs` (no
//! marker and no `#temp` name in the output of a mixed corpus) catch most breakage.
//!
//! **Hooks**
//! - `transpile` calls the read dialect's `preprocess_fn` once on each freshly parsed tree,
//!   then the write dialect's `preprocess_fn` once right before generation, synchronously on
//!   the calling thread, and never caches transformed trees. The thread-local [`ACTIVE`]
//!   context depends on that.
//! - `transpile` skips the read dialect's transform, and so the source hook, when the write
//!   dialect has the same base type: for T-SQL → T-SQL (the sql server family) only the
//!   target hook runs, so that profile runs its source rewrites as pre-target transforms.
//! - The pre-target transforms run first in the target hook, before the built-in target
//!   transform: they see the tree after polyglot's tsql → target pass and can undo what it
//!   did (`spelling::strip_added_null_ordering`, `snowflake::pinned_casts`).
//! - polyglot's T-SQL parsing and normalization canonicalize date parts before any of our
//!   passes run (`DATEPART(w, …)` becomes `WEEK`, `DATEADD(dy, …)` becomes `DAY`), so
//!   `date_guard` marks every `DATEADD` / `DATEDIFF` / `DATEDIFF_BIG` / `DATEPART` call in the
//!   text first (the `ohdsi_written_` name prefix) and reads the part as written.
//! - `Dialect::get(base).transform` is the built-in dialect's whole transform, so calling it
//!   from our `preprocess_fn` keeps every polyglot rewrite (`transform_fn(Ok)` disables the
//!   second run).
//! - `Dialect::transform` always applies the dialect's default complexity guard (AST depth
//!   512), whatever guard the outer transpile call was given ([`complexity_guard`] reaches
//!   only parsing and the outer call); `transforms::set_ops` works around it for `UNION`.
//!   Guard errors are `Error::Parse` with a message starting `E_GUARD_`.
//! - `Dialect::generate` only generates: it runs no transform, so a target pass can generate
//!   a node with the write dialect (`statements::cluster`).
//!
//! **Traversal**
//! - `traversal::transform_all` hands every `Expression` child to the closure, bottom-up.
//!   `dialects::transform_recursive` (used by polyglot's own dialect transforms) does not
//!   visit `Insert.with`, does not descend into `MERGE` or `DPipe` (`||`), but is the only one
//!   that hands `ORDER BY` items to the closure as `Expression::Ordered`
//!   (`transforms::containers`, `transforms::concat`, `transforms::spelling`).
//!
//! **Markers carried through polyglot's passes** (all removed before generation; every one is
//! listed in `transforms::MARKERS`, which a unit test checks against the source and
//! `tests/leak.rs` against the output)
//! - `inferred_type` is metadata its generator ignores. Most of polyglot's transforms keep it
//!   on a node they leave in place; it carries a `DataType::Custom { name: "ohdsi:concat" }`
//!   tag on an `Add` that is a string concatenation (`transforms::concat`), and the pinned
//!   type name of a cast we build (`build::cast`, restored by `transforms::spelling`). Not
//!   every pass keeps the pin: polyglot's tsql → Snowflake pass rebuilds a cast's type (a
//!   named `REAL` becomes `DOUBLE`), so the Snowflake profile writes the pin back into the cast
//!   as a pre-target transform (`snowflake::pinned_casts`).
//! - Table properties on a `CreateTable`, which polyglot's passes keep and the target's
//!   statement pass removes: `ohdsi:select-into` / `ohdsi:oracle-select-into` (made from
//!   `SELECT … INTO`, laid out as SqlRender writes it), `ohdsi:default-distribution` (an
//!   inferred distribution a hint overrides), `ohdsi:emulated-temp` (an emulated temp table,
//!   dropped first), and the hint properties `DISTRIBUTION` / `SORTKEY` (`transforms::hints`).
//! - Name prefixes: `ohdsi_temp__` stands in for a Redshift temp table's `#` and
//!   `ohdsi_global_temp__` for a global temp name's `##` on emulating targets (polyglot strips
//!   both); `ohdsi_written_` marks a date call kept for `date_guard` (text, before parsing).
//! - Function names: `ohdsi:call:NAME` is a call printed verbatim as `NAME(args)`
//!   (`build::verbatim`), `ohdsi:cast:TYPE` Redshift's `CAST(arg as TYPE)`,
//!   `ohdsi:extract:PART` Snowflake's `EXTRACT(PART FROM arg)`, `ohdsi:xor` Redshift's `a # b`,
//!   `ohdsi:concat-call` SQLite's `a || b` (`transforms::concat`: polyglot's tsql → SQLite
//!   normalisation re-types every node of a statement with a division, `ohdsi:concat` included).
//! - A trailing comment `ohdsi:pinned-type:NAME` on a SQLite cast with a pinned type name
//!   (`spelling::shield_pinned_casts`), which polyglot's SQLite normalisation keeps where it
//!   overwrites the `inferred_type` pin.
//! - A trailing comment `ohdsi:shielded-at` on an identifier made from a quoted `@` column
//!   (`spelling::shield_quoted_at_columns`).
//! - A `Paren` whose only trailing comment is `ohdsi:written-nulls` wraps an ordered
//!   expression whose null ordering was written in the source (`transforms::spelling`).
//!   polyglot's passes keep a `Paren`'s comments; only that pass adds or strips null
//!   orderings on the marked node.
//! - `Function.source_dialect = <target>` marks a call as already written for the target:
//!   polyglot's transforms skip such calls (still visiting their arguments) and its generator
//!   prints them unchanged (`build::target_func`, `build::pin_to_target`). A written
//!   `STRFTIME` call carries `source_dialect = TSQL` from the read dialect on, for the same
//!   effect on every target (`ohdsi_dialect::keep_native_strftime`).
//!
//! **Parser shapes**
//! - The T-SQL parser reads a parameter-led name (`@schema.t`, `@schema.#t`) as one
//!   `StageReference` (`transforms::temp_tables`, `statements::update_statistics`).
//! - A statement polyglot recognises but does not parse (`UPDATE STATISTICS`, `PRINT`, a
//!   misspelt verb) becomes `Expression::Command` holding its tokens joined by spaces; the
//!   generator prints a `Command`'s text verbatim (`transforms::statements`).
//! - `Alias.alias_explicit_as` tells `a AS x` from `a x` (`statements::check`,
//!   [`is_fragment`], `transforms::spelling`).
//! - An unquoted `@name` parses as a column named `@name` (`ohdsi_dialect::protect_params`);
//!   polyglot's DuckDB transform turns any column starting with `@` into `ABS`, quoted or
//!   not (`spelling::shield_quoted_at_columns`).
//! - `CreateIndex.clustered` holds T-SQL's `CLUSTERED` / `NONCLUSTERED` as written, and the
//!   generator prints it for every target (`transforms::statements`).
//! - The fork's T-SQL parser reads `IF OBJECT_ID(…) IS NOT NULL [BEGIN] DROP TABLE t [; END]`
//!   as a `DropTable` with `if_exists` and `object_id_args` (the `OBJECT_ID` arguments as
//!   written, for the T-SQL round trip), and `IF OBJECT_ID(…) IS NULL [BEGIN] CREATE TABLE t …
//!   [; END]` as a `CreateTable` with `if_not_exists`; a `BEGIN … END` block matches only when
//!   it holds just that statement. Any other `IF <condition> <statement>` is a `Command`, which
//!   no tree hook sees: the T-SQL family passes it through (`tsql::conditional`), Oracle
//!   rewrites the `IS NULL CREATE TABLE` form as text first (`oracle::conditional`), and every
//!   other target rejects it (`statements::untranslatable_if`).
//!
//! **Generator settings** of the OHDSI write dialects: `normalize_functions`, and
//! `alter_table_include_column_keyword` off for DuckDB and SQLite
//! (`ohdsi_dialect::writer_settings`).

#[cfg(feature = "duckdb-to-hana")]
pub(crate) mod duckdb_to_hana;
#[cfg(any(feature = "sqlrender", feature = "duckdb-to-hana"))]
#[cfg_attr(not(feature = "sqlrender"), allow(dead_code, unused_imports))]
pub(crate) mod engines;
#[cfg(feature = "sqlrender")]
pub(crate) mod hana_dialect;
#[cfg(feature = "sqlrender")]
mod ohdsi_dialect;
#[cfg(any(feature = "sqlrender", feature = "duckdb-to-hana"))]
mod params;
#[cfg(feature = "sqlrender")]
pub(crate) mod profile;
#[cfg(feature = "sqlrender")]
pub(crate) mod spark_insert;
#[cfg(feature = "sqlrender")]
pub(crate) mod transforms;

#[cfg(feature = "sqlrender")]
use crate::dialect::TargetDialect;
use crate::error::TranslateError;
use polyglot_sql::Expression;
#[cfg(feature = "sqlrender")]
use std::cell::RefCell;

#[cfg(feature = "sqlrender")]
/// Per-call context for OHDSI transforms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TransformCtx {
    pub session_id: String,
    pub temp_prefix: String,
    pub target: TargetDialect,
    /// The text of the statement being translated; set per statement by
    /// [`translate_statement_with`]. Lets a transform read tokens polyglot keeps only as text.
    pub statement: String,
    /// The statement's `--HINT` lines (see [`crate::hints`]); polyglot never sees them.
    pub hints: Vec<String>,
    /// Whether the statement ends in `;` in the input. SqlRender's statement patterns end in
    /// `;`, so some of its rules (Redshift's table distribution) apply only to such statements.
    pub terminated: bool,
    /// Whether the tree is `SELECT <statement>` for a statement that is an expression fragment
    /// (see [`translate_statement_with`]): its top `SELECT` is not part of the input.
    pub fragment: bool,
}

#[cfg(feature = "sqlrender")]
/// One OHDSI rewrite over a whole statement tree.
pub(crate) type Transform = fn(Expression, &TransformCtx) -> polyglot_sql::Result<Expression>;

#[cfg(feature = "sqlrender")]
/// One OHDSI rewrite of a statement's text, for input polyglot cannot parse. `None`: unchanged.
pub(crate) type TextTransform = fn(&str, &TransformCtx) -> Option<String>;

#[cfg(feature = "sqlrender")]
/// Which OHDSI transforms run for one call, and through which write dialect.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pipeline {
    /// Run on the statement text before it is parsed, in order.
    pub text: &'static [TextTransform],
    /// Run on the parsed T-SQL AST, before polyglot's own rewrites, in order.
    pub source: &'static [Transform],
    /// Run after polyglot's cross-dialect normalisation, before the target dialect's own
    /// transform (which can move nodes, e.g. `WITHIN GROUP` orderings into a DuckDB call's
    /// argument list), in order.
    pub pre_target: &'static [Transform],
    /// Run after polyglot's tsql → target rewrites, right before generation, in order.
    pub target: &'static [Transform],
    /// Generate through the OHDSI write dialect (target hook + SqlRender generator settings).
    /// `false` means polyglot's built-in write dialect, which never runs `target`.
    pub ohdsi_writer: bool,
}

#[cfg(feature = "sqlrender")]
impl Pipeline {
    /// No OHDSI transforms and polyglot's own write dialect: plain tsql → target.
    pub(crate) const EMPTY: Pipeline = Pipeline {
        text: &[],
        source: &[],
        pre_target: &[],
        target: &[],
        ohdsi_writer: false,
    };
}

#[cfg(feature = "sqlrender")]
/// Whether translated Oracle SQL ends in a PL/SQL block's `END` (see
/// [`transforms::oracle::ends_in_block`]).
pub(crate) fn ends_in_plsql_block(sql: &str) -> bool {
    transforms::oracle::ends_in_block(sql)
}

#[cfg(feature = "sqlrender")]
/// The target side of a target that reached the AST layer.
fn profile_of(t: TargetDialect) -> &'static engines::TargetSide {
    engines::target_side(t)
}

#[cfg(feature = "sqlrender")]
/// The OHDSI pipeline for `target`, from its [`engines::TargetSide`].
pub(crate) fn pipeline(target: TargetDialect) -> Pipeline {
    let p = profile_of(target);
    Pipeline {
        text: p.text,
        source: p.source,
        pre_target: p.pre_target,
        target: p.target,
        ohdsi_writer: true,
    }
}

#[cfg(feature = "sqlrender")]
/// The polyglot write dialect for `t`: OHDSI's own (`ohdsi == true`) or the built-in one.
pub(crate) fn polyglot_target(t: TargetDialect, ohdsi: bool) -> &'static str {
    let p = profile_of(t);
    if ohdsi {
        p.writer
    } else {
        p.plain
    }
}

#[cfg(feature = "sqlrender")]
struct Active {
    ctx: TransformCtx,
    pipeline: Pipeline,
}

#[cfg(feature = "sqlrender")]
thread_local! {
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
}

#[cfg(feature = "sqlrender")]
/// Clears the thread-local context on drop, including during unwinding.
struct ActiveGuard(Option<Active>);

#[cfg(feature = "sqlrender")]
impl ActiveGuard {
    fn set(ctx: &TransformCtx, pipeline: Pipeline) -> Self {
        let prev = ACTIVE.with(|a| {
            a.replace(Some(Active {
                ctx: ctx.clone(),
                pipeline,
            }))
        });
        ActiveGuard(prev)
    }
}

#[cfg(feature = "sqlrender")]
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        let prev = self.0.take();
        ACTIVE.with(|a| *a.borrow_mut() = prev);
    }
}

#[cfg(feature = "sqlrender")]
/// Which half of the active pipeline to run.
#[derive(Debug, Clone, Copy)]
enum Side {
    Source,
    PreTarget,
    Target,
}

#[cfg(feature = "sqlrender")]
/// The target of the active OHDSI call; `None` without one.
fn active_target() -> Option<TargetDialect> {
    ACTIVE.with(|a| a.borrow().as_ref().map(|a| a.ctx.target))
}

#[cfg(feature = "sqlrender")]
/// Runs one side of the active OHDSI pipeline on `expr`. Without an active call this is the
/// identity.
fn run_active(side: Side, expr: Expression) -> polyglot_sql::Result<Expression> {
    let active = ACTIVE.with(|a| a.borrow().as_ref().map(|a| (a.ctx.clone(), a.pipeline)));
    let Some((ctx, pipeline)) = active else {
        return Ok(expr);
    };
    let transforms = match side {
        Side::Source => pipeline.source,
        Side::PreTarget => pipeline.pre_target,
        Side::Target => pipeline.target,
    };
    transforms.iter().try_fold(expr, |e, t| t(e, &ctx))
}

#[cfg(feature = "sqlrender")]
/// Translates one statement (no terminator, no hints) for `ctx.target`.
/// `statement` is the 1-based statement number used in parse errors.
pub(crate) fn translate_statement(
    stmt: &str,
    ctx: &TransformCtx,
    statement: usize,
) -> Result<String, TranslateError> {
    translate_statement_with(stmt, ctx, pipeline(ctx.target), statement)
        .map(transforms::date_guard::restore_date_calls)
}

#[cfg(feature = "sqlrender")]
pub(crate) fn translate_statement_with(
    stmt: &str,
    ctx: &TransformCtx,
    pipeline: Pipeline,
    statement: usize,
) -> Result<String, TranslateError> {
    let mut text = std::borrow::Cow::Borrowed(stmt);
    for t in pipeline.text {
        if let Some(rewritten) = t(&text, ctx) {
            text = std::borrow::Cow::Owned(rewritten);
        }
    }
    let stmt: &str = &text;
    if pipeline.ohdsi_writer {
        // Recursion: the body of an `IF` (T-SQL) or of a PL/SQL block, one level per nesting.
        let body =
            |b: &str| crate::stack::grow(|| translate_statement_with(b, ctx, pipeline, statement));
        if let Some(out) = transforms::tsql::conditional(stmt, ctx, body) {
            return out;
        }
        if let Some(out) = transforms::oracle::conditional(stmt, ctx, body) {
            return out;
        }
        if let Some(message) = transforms::statements::untranslatable_if(stmt, ctx) {
            return Err(TranslateError::Parse { statement, message });
        }
        if let Some(x) = transforms::expand::expand(stmt, ctx) {
            let out = x
                .parts
                .iter()
                .map(|p| translate_unexpanded(p, ctx, pipeline, statement))
                .collect::<Result<Vec<_>, _>>()?;
            return Ok(out.join(x.separator));
        }
    }
    translate_unexpanded(stmt, ctx, pipeline, statement)
}

#[cfg(feature = "sqlrender")]
/// [`translate_statement_with`] without the expansion step (an expansion part may be the
/// statement itself).
fn translate_unexpanded(
    stmt: &str,
    ctx: &TransformCtx,
    pipeline: Pipeline,
    statement: usize,
) -> Result<String, TranslateError> {
    let ctx = &TransformCtx {
        statement: stmt.to_string(),
        ..ctx.clone()
    };
    let _active = ActiveGuard::set(ctx, pipeline);
    let target = polyglot_target(ctx.target, pipeline.ohdsi_writer);
    let first = match transpile(stmt, target) {
        Ok(sql) => return Ok(transforms::temp_tables::unhide_global(sql, ctx)),
        Err(e) if is_parse_error(&e) => e,
        Err(e) => return Err(engine_error(&e)),
    };
    // Not a statement: retry as an expression fragment such as `ISNULL(a, 0)`.
    let wrapped = format!("SELECT {stmt}");
    if is_fragment(&wrapped) {
        let ctx = TransformCtx {
            fragment: true,
            ..ctx.clone()
        };
        let _fragment = ActiveGuard::set(&ctx, pipeline);
        if let Ok(sql) = transpile(&wrapped, target) {
            if let Some(fragment) = strip_select(&sql) {
                return Ok(transforms::temp_tables::unhide_global(
                    fragment.to_string(),
                    &ctx,
                ));
            }
        }
    }
    Err(TranslateError::Parse {
        statement,
        message: first.to_string(),
    })
}

#[cfg(feature = "sqlrender")]
/// General sqlglot-style transpile between two polyglot dialect names (plus `"ohdsi"` as a
/// read dialect). See [`crate::transpile()`] for the contract.
pub(crate) fn transpile_general(
    sql: &str,
    read: &str,
    write: &str,
) -> Result<Vec<String>, TranslateError> {
    use polyglot_sql::{Dialect, DialectType};
    let engine = |e: polyglot_sql::Error| {
        if is_parse_error(&e) {
            TranslateError::Parse {
                statement: 1,
                message: e.to_string(),
            }
        } else {
            engine_error(&e)
        }
    };
    // Register first, so which names are known never depends on earlier calls.
    ohdsi_dialect::ensure_registered().map_err(engine)?;
    if let Some((from, route)) = engines::transpile_source(read) {
        // The `translate_from` path of the source the table reads with `read` (`"ohdsi"`: the
        // SqlRender pipeline exactly as `translate` runs it; `"hana"`: HANA's verified
        // mappings), statement by statement, for the SqlRender target `write` names.
        let target = TargetDialect::from_name(write)?;
        let opts = crate::TranslateOptions::default();
        let (out, _) = match route {
            engines::Route::Compatible => {
                crate::translate::translate_statements(sql, target, &opts)?
            }
            _ => crate::translate::preserving_statements(from, sql, target, &opts)?,
        };
        return Ok(out);
    }
    for name in [read, write] {
        // The OHDSI dialects are internal: only `read == "ohdsi"` selects them.
        if ohdsi_dialect::is_internal(name) || Dialect::get_by_name(name).is_none() {
            return Err(TranslateError::UnknownDialect(name.to_string()));
        }
    }
    // Only reading HANA is verified; polyglot's HANA output is not.
    if Dialect::get_by_name(write).is_some_and(|d| d.dialect_type() == DialectType::HANA) {
        return Err(TranslateError::Unsupported {
            construct: "HANA output (only HANA input is verified)".to_string(),
            target: write.to_string(),
        });
    }
    polyglot_sql::transpile_by_name(sql, read, write).map_err(engine)
}

#[cfg(feature = "sqlrender")]
/// `sql` transpiled by polyglot from its built-in `read` dialect to its built-in `write`
/// dialect, without the OHDSI dialects, under [`complexity_guard`], raising on every construct
/// polyglot knows `write` lacks ([`TranslateError::Unsupported`] naming `target`). The
/// `Preserving` route of [`crate::engine::translate`] for a pair without verified mappings.
pub(crate) fn transpile_plain(
    sql: &str,
    read: polyglot_sql::DialectType,
    write: polyglot_sql::DialectType,
    target: &str,
) -> Result<Vec<String>, TranslateError> {
    let opts = polyglot_sql::TranspileOptions::default()
        .with_complexity_guard(complexity_guard())
        .with_unsupported_level(polyglot_sql::UnsupportedLevel::Raise);
    let out = crate::guarded(|| polyglot_sql::Dialect::get(read).transpile_with(sql, write, opts))?;
    out.map_err(|e| match e {
        polyglot_sql::Error::Unsupported { feature, .. } => TranslateError::Unsupported {
            construct: feature,
            target: target.to_string(),
        },
        e if is_parse_error(&e) => TranslateError::Parse {
            statement: 1,
            message: e.to_string(),
        },
        e => engine_error(&e),
    })
}

#[cfg(feature = "sqlrender")]
fn transpile(stmt: &str, target: &str) -> polyglot_sql::Result<String> {
    let out = transpile_ohdsi(stmt, target)?;
    Ok(out.join(";\n"))
}

/// The AST depth limit for OHDSI SQL. polyglot's default (512) stops a left-deep chain of
/// 513 `UNION`s, which generated OHDSI SQL (one branch per concept set or analysis)
/// reaches; polyglot itself allows 4096 for ClickHouse. Its traversals and the parser are
/// stack-safe at that depth (`stacker` feature).
const MAX_AST_DEPTH: usize = 4096;

/// The parser depth limit on wasm32. polyglot lowers its default there to 32, which refuses
/// ordinary nesting; the WebAssembly binding gives its module a stack for the native limit
/// (polyglot's 1024, which the deepest statement the AST guard accepts needs) and bounds the
/// nesting itself.
#[cfg(target_arch = "wasm32")]
const WASM_MAX_PARSER_DEPTH: usize = 1024;

/// polyglot's complexity guard with [`MAX_AST_DEPTH`].
fn complexity_guard() -> polyglot_sql::ComplexityGuardOptions {
    #[allow(unused_mut)]
    let mut guard = polyglot_sql::ComplexityGuardOptions {
        max_ast_depth: Some(MAX_AST_DEPTH),
        ..Default::default()
    };
    #[cfg(target_arch = "wasm32")]
    {
        guard.max_parser_depth = Some(WASM_MAX_PARSER_DEPTH);
    }
    guard
}

#[cfg(feature = "sqlrender")]
/// `polyglot_sql::transpile_by_name(sql, "ohdsi", target)` under [`complexity_guard`].
fn transpile_ohdsi(sql: &str, target: &str) -> polyglot_sql::Result<Vec<String>> {
    ohdsi_dialect::ensure_registered()?;
    let opts = polyglot_sql::TranspileOptions::default().with_complexity_guard(complexity_guard());
    polyglot_sql::transpile_with_by_name(sql, ohdsi_dialect::NAME, target, &opts)
}

#[cfg(feature = "sqlrender")]
/// One statement of OHDSI SQL parsed as the translator reads it, before any transform.
pub(crate) fn parse_source(sql: &str) -> polyglot_sql::Result<Vec<Expression>> {
    parse(sql, ohdsi_dialect::NAME)
}

#[cfg(feature = "sqlrender")]
/// `polyglot_sql::parse_by_name(sql, dialect)` under [`complexity_guard`].
pub(crate) fn parse(sql: &str, dialect: &str) -> polyglot_sql::Result<Vec<Expression>> {
    ohdsi_dialect::ensure_registered()?;
    let d = polyglot_sql::Dialect::get_by_name(dialect).ok_or_else(|| {
        polyglot_sql::Error::Internal(format!("dialect {dialect} is not registered"))
    })?;
    d.parse_with_options(
        sql,
        &polyglot_sql::ParseOptions {
            complexity_guard: Some(complexity_guard()),
        },
    )
}

/// `sql` read by polyglot's built-in `dialect` under [`complexity_guard`], without the OHDSI
/// dialects.
#[cfg(feature = "duckdb-to-hana")]
fn parse_builtin(
    sql: &str,
    dialect: polyglot_sql::DialectType,
) -> polyglot_sql::Result<Vec<Expression>> {
    polyglot_sql::Dialect::get(dialect).parse_with_options(
        sql,
        &polyglot_sql::ParseOptions {
            complexity_guard: Some(complexity_guard()),
        },
    )
}

/// A syntax error in the input. polyglot reports its complexity limits (`E_GUARD_…`) as
/// parse errors too; those are not syntax errors (see [`engine_error`]).
fn is_parse_error(e: &polyglot_sql::Error) -> bool {
    match e {
        polyglot_sql::Error::Parse { message, .. } => !is_guard_error(message),
        polyglot_sql::Error::Tokenize { .. } | polyglot_sql::Error::Syntax { .. } => true,
        _ => false,
    }
}

fn is_guard_error(message: &str) -> bool {
    message.starts_with("E_GUARD_")
}

/// A non-syntax polyglot error as [`TranslateError::Engine`]; a complexity limit says so,
/// whether the parser or the generator hit it.
fn engine_error(e: &polyglot_sql::Error) -> TranslateError {
    match e {
        polyglot_sql::Error::Parse { message, .. } | polyglot_sql::Error::Generate(message)
            if is_guard_error(message) =>
        {
            TranslateError::Engine(format!(
                "statement exceeds the SQL engine's complexity limits: {message}"
            ))
        }
        other => TranslateError::Engine(other.to_string()),
    }
}

#[cfg(feature = "sqlrender")]
/// Whether `wrapped` (`SELECT <stmt>`) reads as a single expression fragment: one projection
/// that is not an alias written without `AS`, and no clause at all. Otherwise the `SELECT`
/// retry would turn broken statements into confident garbage (`SELEC a FROM t` read as
/// `SELECT SELEC AS a FROM t`).
fn is_fragment(wrapped: &str) -> bool {
    let Ok(mut parsed) = parse(wrapped, ohdsi_dialect::NAME) else {
        return false;
    };
    let (1, Some(Expression::Select(s))) = (parsed.len(), parsed.pop()) else {
        return false;
    };
    let implicit_alias =
        matches!(&s.expressions[..], [Expression::Alias(a)] if !a.alias_explicit_as);
    s.expressions.len() == 1
        && !implicit_alias
        && s.from.is_none()
        && s.joins.is_empty()
        && s.where_clause.is_none()
        && s.group_by.is_none()
        && s.having.is_none()
        && s.qualify.is_none()
        && s.order_by.is_none()
        && s.limit.is_none()
        && s.offset.is_none()
        && s.fetch.is_none()
        && s.top.is_none()
        && s.into.is_none()
        && s.with.is_none()
        && !s.distinct
}

#[cfg(feature = "sqlrender")]
fn strip_select(sql: &str) -> Option<&str> {
    let head = sql.get(..7)?;
    head.eq_ignore_ascii_case("SELECT ").then(|| &sql[7..])
}

#[cfg(feature = "sqlrender")]
#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> TransformCtx {
        TransformCtx {
            session_id: "abcdefgh".into(),
            temp_prefix: String::new(),
            target: TargetDialect::DuckDb,
            statement: String::new(),
            hints: Vec::new(),
            terminated: false,
            fragment: false,
        }
    }

    fn rename_t(e: Expression, _: &TransformCtx) -> polyglot_sql::Result<Expression> {
        polyglot_sql::dialects::transform_recursive(e, &|n| match n {
            Expression::Table(mut t) if t.name.name == "t" => {
                t.name.name = "renamed".into();
                Ok(Expression::Table(t))
            }
            other => Ok(other),
        })
    }

    fn source_only(source: &'static [Transform]) -> Pipeline {
        Pipeline {
            source,
            ..Pipeline::EMPTY
        }
    }

    #[test]
    fn source_pipeline_runs_before_polyglot_rewrites() {
        static P: [Transform; 1] = [rename_t];
        let out =
            translate_statement_with("SELECT TOP 1 a FROM t", &ctx(), source_only(&P), 1).unwrap();
        assert_eq!(out, "SELECT a FROM renamed LIMIT 1");
        // The context is cleared after the call.
        assert!(ACTIVE.with(|a| a.borrow().is_none()));
    }

    /// Replaces every `CEIL` node (polyglot's rewrite of T-SQL `CEILING`) with a call `FLOOR`.
    fn ceil_to_floor(e: Expression, _: &TransformCtx) -> polyglot_sql::Result<Expression> {
        polyglot_sql::dialects::transform_recursive(e, &|n| match n {
            Expression::Ceil(c) => Ok(Expression::Function(Box::new(
                polyglot_sql::expressions::Function::new("FLOOR", vec![c.this]),
            ))),
            other => Ok(other),
        })
    }

    #[test]
    fn target_pipeline_runs_after_polyglot_rewrites() {
        static P: [Transform; 1] = [ceil_to_floor];
        let pipe = Pipeline {
            target: &P,
            ohdsi_writer: true,
            ..Pipeline::EMPTY
        };
        // The source side sees a T-SQL call `CEILING`, the target side polyglot's `CEIL`.
        let out = translate_statement_with("SELECT CEILING(a)", &ctx(), pipe, 1).unwrap();
        assert_eq!(out, "SELECT FLOOR(a)");
        // The target pipeline needs the OHDSI write dialect.
        let plain = Pipeline {
            ohdsi_writer: false,
            ..pipe
        };
        let out = translate_statement_with("SELECT CEILING(a)", &ctx(), plain, 1).unwrap();
        assert_eq!(out, "SELECT CEIL(a)");
    }

    #[test]
    fn ohdsi_writer_keeps_function_name_case() {
        let pipe = Pipeline {
            ohdsi_writer: true,
            ..Pipeline::EMPTY
        };
        let out = translate_statement_with("SELECT my_udf(a), Count(*)", &ctx(), pipe, 1).unwrap();
        assert_eq!(out, "SELECT my_udf(a), Count(*)");
    }

    fn boom(_: Expression, _: &TransformCtx) -> polyglot_sql::Result<Expression> {
        panic!("transform exploded")
    }

    #[test]
    fn panic_inside_polyglot_becomes_engine_error() {
        static P: [Transform; 1] = [boom];
        let c = ctx();
        for pipe in [
            source_only(&P),
            Pipeline {
                target: &P,
                ohdsi_writer: true,
                ..Pipeline::EMPTY
            },
        ] {
            let res = crate::guarded(|| translate_statement_with("SELECT 1", &c, pipe, 1));
            match res {
                Err(TranslateError::Engine(m)) => assert!(m.contains("transform exploded"), "{m}"),
                other => panic!("expected Engine, got {other:?}"),
            }
            assert!(ACTIVE.with(|a| a.borrow().is_none()));
        }
    }

    /// A complexity limit is reported the same way whether the parser or the generator hits it.
    #[test]
    fn complexity_limits_are_engine_errors() {
        let message = "E_GUARD_AST_DEPTH_EXCEEDED: value 4097 exceeds configured limit 4096";
        let want = TranslateError::Engine(format!(
            "statement exceeds the SQL engine's complexity limits: {message}"
        ));
        assert_eq!(
            engine_error(&polyglot_sql::Error::Generate(message.into())),
            want
        );
        assert_eq!(
            engine_error(&polyglot_sql::Error::parse(message, 1, 1, 0, 0)),
            want
        );
        assert_eq!(
            engine_error(&polyglot_sql::Error::Generate("other".into())),
            TranslateError::Engine("Generation error: other".into())
        );
    }

    #[test]
    fn polyglot_targets() {
        assert_eq!(
            polyglot_target(TargetDialect::PostgreSql, false),
            "postgresql"
        );
        assert_eq!(polyglot_target(TargetDialect::DuckDb, false), "duckdb");
        assert_eq!(polyglot_target(TargetDialect::TrexDb, false), "duckdb");
        assert_eq!(
            polyglot_target(TargetDialect::PostgreSql, true),
            "ohdsi-postgresql"
        );
        assert_eq!(polyglot_target(TargetDialect::DuckDb, true), "ohdsi-duckdb");
        assert_eq!(polyglot_target(TargetDialect::TrexDb, true), "ohdsi-duckdb");
        for d in crate::supported_dialects() {
            assert!(pipeline(*d).ohdsi_writer);
        }
    }
}
