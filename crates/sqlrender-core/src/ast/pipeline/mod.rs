//! The staged pipeline every translation runs through: [`plan`] picks the route of a pair in a
//! mode and fills a [`Plan`]'s [`Stages`]; [`run`] runs it.
//!
//! The stages, in order ([`Stage`]): split, protect, parse, source normalisation, the semantic
//! pass (`Exact` only), the target transforms, generate, bind. How the engine stages (parse to
//! generate) run is the plan's [`EnginePath`]:
//!
//! - [`EnginePath::Hooked`] (`Compatible`, and `Preserving` HANA input): one
//!   `polyglot_sql::transpile_with_by_name` call per statement, through the OHDSI dialects'
//!   hooks, which read the plan from the thread-local context `ast::ACTIVE` and run its
//!   [`Stages::source`], [`Stages::pre_target`] and [`Stages::target`] transforms
//!   (see `ast`'s module documentation).
//! - [`EnginePath::Plain`] (`Preserving` without verified mappings): polyglot's own
//!   transpilation of the whole input, with no hook.
//! - [`EnginePath::Direct`] (`Exact`): calls, one per stage: the source's parser, the semantic
//!   pass (`exact`'s translator), the pair's spelling (polyglot's
//!   [`normalize_pair`](polyglot_sql::dialects::normalize_pair)) and the generator that places
//!   each `?` (`params::place`).
//!
//! Every option a route cannot honour is declined ([`TranslateError::Unsupported`] naming the
//! option), never ignored.

mod stages;

#[cfg(feature = "sqlrender")]
pub(crate) use stages::BindStep;
pub(crate) use stages::{EnginePath, Stage, Stages};

use crate::ast::engines::{self, EngineProfile, Targets};
use crate::engine::{Engine, Fallback, Mode, Options, ParamStyle, Translated};
use crate::error::TranslateError;
#[cfg(feature = "sqlrender")]
use crate::options::TranslateOptions;

/// What [`run`] does: the pair, the mode that runs, and its stages.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Plan {
    /// The source engine's profile.
    pub from: &'static EngineProfile,
    /// The target engine's profile.
    pub to: &'static EngineProfile,
    /// The source and target as the caller named them: engines that translate alike share a
    /// profile (TrexDB has DuckDB's), and SqlRender tells them apart.
    pub engines: (Engine, Engine),
    /// The mode that runs: `Preserving` where an `Exact` call runs `Preserving` (no catalog,
    /// or [`Fallback::Preserving`] for a pair without proven semantics).
    pub mode: Mode,
    /// What runs in each stage.
    pub stages: Stages,
}

/// The plan of `from` → `to` in `mode`:
///
/// - `Compatible`: SqlRender's stages for `to`, for a source that reads OHDSI SQL;
/// - `Preserving`: the source's verified mappings for `to`; for a source with verified
///   targets, those mappings anyway (they decline each statement for another target);
///   polyglot's transpilation for two engines with a polyglot dialect each, never to HANA and
///   never from a source that needs protecting (HANA, OHDSI SQL); else the source's
///   `no_route` error;
/// - `Exact`: the pair's proven translation, given a catalog. Without one, `Preserving`
///   where the pair has a route, else `no_route`; for a pair without proven semantics,
///   `Preserving` with [`Fallback::Preserving`] and a route, else `Unsupported`.
pub(crate) fn plan(
    from: Engine,
    to: Engine,
    mode: Mode,
    opts: &Options<'_>,
) -> Result<Plan, TranslateError> {
    match mode {
        Mode::Compatible => {
            if engines::source_side(from).is_some_and(|side| side.compatible_reader.is_some()) {
                compatible(from, to, opts)
            } else {
                Err(unsupported(
                    "Compatible mode (SqlRender) reads OHDSI SQL only",
                    to,
                ))
            }
        }
        Mode::Preserving => match preserving_route(from, to) {
            Some(route) => preserving(route, from, to, opts),
            // A source with verified targets declines each statement for another target
            // itself, as `crate::translate_from` does (blank input still translates, and the
            // options are checked first); its SQL never goes to plain polyglot.
            None if engines::source_side(from)
                .is_some_and(|side| matches!(side.preserving_to, Targets::Only(_))) =>
            {
                preserving(PreservingRoute::Verified, from, to, opts)
            }
            None => Err(engines::no_route(from, to)),
        },
        Mode::Exact => exact(from, to, opts),
    }
}

/// A plan of `stages`.
fn new_plan(from: Engine, to: Engine, mode: Mode, stages: Stages) -> Plan {
    Plan {
        from: engines::profile(from),
        to: engines::profile(to),
        engines: (from, to),
        mode,
        stages,
    }
}

/// The plan of OHDSI SQL (SQL Server) to `to` with `stages`, in `Compatible` mode (tests and
/// the empty-pipeline hook).
#[cfg(feature = "sqlrender")]
pub(crate) fn ohdsi_plan(to: Engine, stages: Stages) -> Plan {
    new_plan(Engine::SqlServer, to, Mode::Compatible, stages)
}

/// `Compatible` mode: SqlRender's stages for `to`.
#[cfg(feature = "sqlrender")]
fn compatible(from: Engine, to: Engine, opts: &Options<'_>) -> Result<Plan, TranslateError> {
    let Some(side) = engines::profile(to).target else {
        return Err(crate::translate::not_a_sqlrender_target(to));
    };
    if !opts.params.is_empty() {
        return Err(unsupported(
            "Options::params with OHDSI SQL (it has no positional parameters)",
            to,
        ));
    }
    Ok(new_plan(
        from,
        to,
        Mode::Compatible,
        Stages::compatible(side),
    ))
}

/// Without the `sqlrender` feature there is no `Compatible` mode.
#[cfg(not(feature = "sqlrender"))]
fn compatible(_from: Engine, to: Engine, _opts: &Options<'_>) -> Result<Plan, TranslateError> {
    Err(unsupported(
        "Compatible mode (built without the sqlrender feature)",
        to,
    ))
}

/// `Exact` mode, as [`plan`] says.
fn exact(from: Engine, to: Engine, opts: &Options<'_>) -> Result<Plan, TranslateError> {
    let route = preserving_route(from, to);
    if opts.catalog.is_none() {
        return match route {
            Some(route) => preserving(route, from, to, opts),
            None => Err(engines::no_route(from, to)),
        };
    }
    if engines::route(from, to, Some(Mode::Exact)).is_err() {
        return match (opts.fallback, route) {
            (Fallback::Preserving, Some(route)) => preserving(route, from, to, opts),
            _ => Err(unsupported(
                format!(
                    "{} to {} has no proven semantics (Exact)",
                    engines::profile(from).display,
                    engines::profile(to).display
                ),
                to,
            )),
        };
    }
    Ok(new_plan(from, to, Mode::Exact, Stages::direct()))
}

/// How a pair translates in `Preserving` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "sqlrender"), allow(dead_code))] // no Preserving route without it
pub(crate) enum PreservingRoute {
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
pub(crate) fn preserving_route(from: Engine, to: Engine) -> Option<PreservingRoute> {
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
pub(crate) fn preserving_route(_from: Engine, _to: Engine) -> Option<PreservingRoute> {
    None
}

/// The polyglot dialect that is `e`'s own: its profile's, but for the engines SqlRender writes
/// through another engine's dialect (a stand-in: Impala, Netezza, IRIS).
#[cfg(feature = "sqlrender")]
fn polyglot_dialect(e: Engine) -> Option<polyglot_sql::DialectType> {
    let profile = engines::profile(e);
    (!profile.stand_in).then_some(profile.base)
}

/// The plan of `Preserving` mode through `route`.
#[cfg(feature = "sqlrender")]
pub(crate) fn preserving(
    route: PreservingRoute,
    from: Engine,
    to: Engine,
    opts: &Options<'_>,
) -> Result<Plan, TranslateError> {
    let stages = match route {
        PreservingRoute::Verified => {
            // HANA's is the one verified Preserving reader.
            let reader = engines::profile(from).engine;
            if reader != Engine::Hana {
                unreachable!("{} has no verified Preserving reader", reader.name());
            }
            if engines::profile(to).target.is_none() {
                return Err(crate::translate::not_a_sqlrender_target(to));
            }
            if !opts.params.is_empty() {
                return Err(unsupported(
                    "Options::params with HANA input (the types of its `?` parameters are \
                     Options::sqlrender's param_types)",
                    to,
                ));
            }
            Stages::hana(match opts.param_style {
                ParamStyle::Question => BindStep::QuestionMarks,
                _ => BindStep::None,
            })
        }
        PreservingRoute::Polyglot { read, write } => {
            if !opts.params.is_empty() {
                return Err(unsupported(
                    "Options::params on polyglot's Preserving route (it takes no parameter \
                     types)",
                    to,
                ));
            }
            // SqlRender's options apply to OHDSI SQL and HANA input only.
            let unset = TranslateOptions {
                param_style: opts.param_style,
                ..TranslateOptions::default()
            };
            if sqlrender_options(opts) != unset {
                return Err(unsupported(
                    "Options::sqlrender on polyglot's Preserving route (SqlRender's options \
                     apply to OHDSI SQL and HANA input only)",
                    to,
                ));
            }
            Stages::plain(read, write)
        }
    };
    Ok(new_plan(from, to, Mode::Preserving, stages))
}

/// Without the `sqlrender` feature there is no `Preserving` route.
#[cfg(not(feature = "sqlrender"))]
pub(crate) fn preserving(
    _route: PreservingRoute,
    from: Engine,
    to: Engine,
    _opts: &Options<'_>,
) -> Result<Plan, TranslateError> {
    Err(engines::no_route(from, to))
}

/// Runs `plan` on `sql`.
pub(crate) fn run(
    sql: &str,
    plan: &Plan,
    opts: &Options<'_>,
) -> Result<Translated, TranslateError> {
    match plan.stages.engine {
        #[cfg(feature = "sqlrender")]
        EnginePath::Hooked => {
            let (out, terminated) = statements(sql, plan, opts)?;
            let (statements, terminated) = kept_statements(out, terminated);
            Ok(untyped(statements, terminated, plan.mode))
        }
        #[cfg(feature = "sqlrender")]
        EnginePath::Plain { read, write } => run_plain(sql, read, write, plan),
        EnginePath::Direct => run_direct(sql, plan, opts),
    }
}

/// The stages [`run`] goes through for `sql`, in order, as each records itself (the hooks
/// record theirs from inside polyglot's transpile).
#[cfg(test)]
pub(crate) fn trace(sql: &str, plan: &Plan, opts: &Options<'_>) -> Vec<Stage> {
    TRACE.with(|t| *t.borrow_mut() = Some(Vec::new()));
    let _ = run(sql, plan, opts);
    TRACE.with(|t| t.borrow_mut().take().unwrap_or_default())
}

#[cfg(test)]
thread_local! {
    /// The stages recorded since [`trace`] started; `None` outside it.
    static TRACE: std::cell::RefCell<Option<Vec<Stage>>> = const { std::cell::RefCell::new(None) };
}

/// Notes that `stage` runs (for [`trace`]; nothing outside tests).
pub(crate) fn record(stage: Stage) {
    #[cfg(test)]
    TRACE.with(|t| {
        if let Some(t) = t.borrow_mut().as_mut() {
            t.push(stage);
        }
    });
    #[cfg(not(test))]
    let _ = stage;
}

/// Notes, from the OHDSI write dialect's hook, that the target stage runs. Where the reader
/// had no hook of its own (polyglot's built-in HANA reader, or a pair polyglot skips the read
/// transform for), its source normalisation ran inside the transpile since the parse.
#[cfg(feature = "sqlrender")]
pub(crate) fn record_target() {
    #[cfg(test)]
    TRACE.with(|t| {
        if let Some(t) = t.borrow_mut().as_mut() {
            if t.last() == Some(&Stage::Parse) {
                t.push(Stage::SourceNormalise);
            }
            t.push(Stage::Target);
        }
    });
}

/// One translated statement. `None`: a non-blank statement the target drops entirely (its
/// translation is empty, such as Snowflake's `UPDATE STATISTICS`); SqlRender's pattern
/// consumes such a statement with its `;`. A blank statement (`;;`) is `Some("")` and keeps
/// its `;`.
#[cfg(feature = "sqlrender")]
pub(crate) type Kept = Option<String>;

/// The statements of `out` that are kept, and whether their join ends in `;`: iff the input
/// did, but where the last statement is dropped, iff any is kept.
#[cfg(feature = "sqlrender")]
pub(crate) fn kept_statements(out: Vec<Kept>, terminated: bool) -> (Vec<String>, bool) {
    // Every statement but the last ended in `;`, so a kept statement before a dropped last
    // one still has its `;`.
    let last_dropped = out.last().is_some_and(Option::is_none);
    let kept: Vec<String> = out.into_iter().flatten().collect();
    let ends_in_semicolon = if last_dropped {
        !kept.is_empty()
    } else {
        terminated
    };
    (kept, ends_in_semicolon)
}

/// SqlRender's options of `opts`, with `opts.param_style` (the only style the pipeline reads).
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
        admits: crate::engine::Admission::default(),
        columns: None,
        mode,
    }
}

/// The [`EnginePath::Hooked`] stages: each statement of `sql` (split as SqlRender's `splitSql`
/// does) translated, and whether the last input statement ended in `;`. OHDSI SQL
/// (`Compatible`): a statement the target drops is `None` (see [`Kept`]); HANA input: a blank
/// statement is `Some("")`.
#[cfg(feature = "sqlrender")]
pub(crate) fn statements(
    sql: &str,
    plan: &Plan,
    opts: &Options<'_>,
) -> Result<(Vec<Kept>, bool), TranslateError> {
    use crate::split::split_sql_terminated;
    let sqlrender = sqlrender_options(opts);
    let ctx = crate::translate::context(plan.engines.1, &sqlrender)?;
    debug_assert_eq!(
        plan.from.source.as_ref().map(|side| side.split),
        Some(engines::Split::SqlRender)
    );
    record(Stage::Split);
    let parts = split_sql_terminated(sql);
    let mut out = Vec::with_capacity(parts.len());
    // The `?` parameters of HANA input before the statement.
    let mut params = 0;
    for (i, (stmt, terminated)) in parts.iter().enumerate() {
        out.push(match plan.mode {
            Mode::Compatible => ohdsi_statement(stmt, *terminated, &ctx, plan, i + 1)?,
            _ if stmt.trim().is_empty() => Some(String::new()),
            _ => {
                let before = params;
                let (sql, n) = crate::guarded(|| {
                    crate::ast::hana_dialect::translate_statement(
                        stmt,
                        &ctx,
                        &sqlrender,
                        plan,
                        before,
                        i + 1,
                    )
                })??;
                params += n;
                Some(sql)
            }
        });
    }
    let terminated = parts.last().is_some_and(|(_, terminated)| *terminated);
    // The parameters were bound statement by statement (`hana_dialect`).
    record(Stage::Bind);
    Ok((out, terminated))
}

/// One statement of OHDSI SQL: its `--HINT` lines kept for the target, its body translated.
#[cfg(feature = "sqlrender")]
fn ohdsi_statement(
    stmt: &str,
    terminated: bool,
    ctx: &crate::ast::TransformCtx,
    plan: &Plan,
    n: usize,
) -> Result<Kept, TranslateError> {
    use crate::hints;
    let (hint_lines, body) = hints::extract_hints(stmt);
    let hint_lines = hints::kept(&hint_lines, ctx.target);
    if body.trim().is_empty() {
        return Ok(Some(hints::reattach(&hint_lines, String::new())));
    }
    let ctx = crate::ast::TransformCtx {
        hints: hint_lines.clone(),
        terminated,
        ..ctx.clone()
    };
    let translated = crate::guarded(|| crate::ast::translate_statement(&body, &ctx, plan, n))??;
    if translated.is_empty() && hint_lines.is_empty() {
        return Ok(None);
    }
    Ok(Some(hints::reattach(&hint_lines, translated)))
}

/// [`EnginePath::Plain`]: polyglot's transpilation of the whole input. It writes a parameter
/// as polyglot spells it, whatever [`Options::param_style`] says, so input with one is
/// declined.
#[cfg(feature = "sqlrender")]
fn run_plain(
    sql: &str,
    read: polyglot_sql::DialectType,
    write: polyglot_sql::DialectType,
    plan: &Plan,
) -> Result<Translated, TranslateError> {
    use polyglot_sql::traversal::ExpressionWalk;
    use polyglot_sql::Expression;
    let to = plan.engines.1;
    record(Stage::Split);
    record(Stage::Protect);
    // Input polyglot cannot parse gets the transpile's own error below.
    if let Ok(Ok(statements)) = crate::guarded(|| super::parse_builtin(sql, read)) {
        let parameter =
            |e: &Expression| matches!(e, Expression::Parameter(_) | Expression::Placeholder(_));
        if statements.iter().any(|s| s.contains(parameter)) {
            return Err(unsupported(
                "a parameter on polyglot's Preserving route (it cannot write \
                 Options::param_style)",
                to,
            ));
        }
    }
    let statements = super::transpile_plain(sql, read, write, to.name())?;
    // Parse to generate ran inside the transpile.
    for stage in [
        Stage::Parse,
        Stage::SourceNormalise,
        Stage::Target,
        Stage::Generate,
        Stage::Bind,
    ] {
        record(stage);
    }
    Ok(untyped(
        statements,
        sql.trim_end().ends_with(';'),
        Mode::Preserving,
    ))
}

/// [`EnginePath::Direct`] for a pair with a proven translation (the source side's `exact_to`),
/// under the conditions it is proven under (its [`engines::ExactTo`]).
#[cfg(feature = "exact")]
fn run_direct(sql: &str, plan: &Plan, opts: &Options<'_>) -> Result<Translated, TranslateError> {
    use crate::engine::semantics::Question;
    use crate::engine::views;
    let (from, to) = plan.engines;
    let Some(catalog) = opts.catalog else {
        return Err(engines::no_route(from, to));
    };
    // Only a proven translation: never run the Exact stages for another pair, whatever the
    // plan says.
    let proven = engines::source_side(from).and_then(|side| side.exact(to));
    let (Ok(_), Some(&engines::ExactTo { view, output, .. })) =
        (engines::route(from, to, Some(Mode::Exact)), proven)
    else {
        return Err(TranslateError::Engine(format!(
            "internal error: the Exact stages planned for {} to {}, which has no proven \
             translation",
            plan.from.display, plan.to.display
        )));
    };
    if opts.view.name != view {
        return Err(unsupported(
            format!(
                "{} reading {} through the {} view (Exact is proven for {} only)",
                plan.from.display, plan.to.display, opts.view.name, view
            ),
            to,
        ));
    }
    if opts.output != output {
        return Err(unsupported(
            match output {
                crate::engine::OutputNames::Positional => format!(
                    "{} to {} with output names as written (Exact names them c1 … cN)",
                    plan.from.display, plan.to.display
                ),
                crate::engine::OutputNames::AsWritten => format!(
                    "{} to {} with positional output names (Exact names them as written)",
                    plan.from.display, plan.to.display
                ),
            },
            to,
        ));
    }
    // The styles the target reads: `$n` where it has them, `?` where it numbers them.
    let target_params = plan.to.semantics.map(|s| &s.params);
    let writable = match opts.param_style {
        ParamStyle::Question => target_params.is_some_and(|p| p.question != Question::None),
        ParamStyle::Dollar => target_params.is_some_and(|p| p.dollar),
    };
    if !writable {
        return Err(unsupported(
            match opts.param_style {
                ParamStyle::Dollar => "Options::param_style other than Question in Exact mode (it \
                                       writes each parameter as `?`, with Translated::binds)"
                    .to_string(),
                ParamStyle::Question => format!(
                    "Options::param_style Question in Exact mode ({} has no `?` parameters)",
                    plan.to.display
                ),
            },
            to,
        ));
    }
    if sqlrender_options_set(opts) {
        return Err(unsupported(
            "Options::sqlrender in Exact mode (SqlRender's options apply to OHDSI SQL and HANA \
             input only)",
            to,
        ));
    }
    // The input is one statement (`Split::Whole`, or `Split::SqlRender` with the walker taking
    // one statement); the walker protects what its source's reader must not see.
    record(Stage::Split);
    record(Stage::Protect);
    // Each parameter type as the translation takes it: one it does not is `OTHER`.
    let params = opts.params.iter().cloned().map(taken_param_type).collect();
    // A column's own source type replaces the view's only where the view converts nothing.
    let scan = ScanCatalog {
        catalog,
        typed_ok: opts.view.name == views::NATIVE.name,
        typed: std::cell::Cell::new(false),
    };
    let direct = Options {
        catalog: Some(&scan),
        params,
        ..opts.clone()
    };
    let result = crate::translate::guarded(std::panic::AssertUnwindSafe(|| {
        crate::ast::exact::translate(sql, plan, &direct)
    }))?;
    if scan.typed.get() {
        return Err(unsupported(
            "a catalog column with its own source type (Exact reads every column through the view)",
            to,
        ));
    }
    result
}

/// A parameter type as the Exact translation takes it: an unbounded text, or a signed integer of
/// 8, 16, 32 or 64 bits (DuckDB's `VARCHAR`, `TINYINT`, `SMALLINT`, `INTEGER` and `BIGINT`, as
/// `crate::DuckDbParamType` names them); any other type is `OTHER`, which admits no value.
#[cfg(feature = "exact")]
fn taken_param_type(t: crate::engine::NType) -> crate::engine::NType {
    use crate::engine::NType;
    let taken = matches!(
        t,
        NType::Text {
            max_units: None,
            fixed: false,
        } | NType::Int {
            bits: 8 | 16 | 32 | 64,
            signed: true,
        }
    );
    if taken {
        t
    } else {
        NType::Opaque("OTHER".to_string())
    }
}

/// Whether `opts` sets any of SqlRender's options (its `param_style` aside, which is never
/// read: [`Options::param_style`] is).
#[cfg(all(feature = "exact", feature = "sqlrender"))]
fn sqlrender_options_set(opts: &Options<'_>) -> bool {
    let unset = TranslateOptions {
        param_style: opts.sqlrender.param_style,
        ..TranslateOptions::default()
    };
    opts.sqlrender != unset
}

/// Without the `sqlrender` feature there are no SqlRender options.
#[cfg(all(feature = "exact", not(feature = "sqlrender")))]
fn sqlrender_options_set(_opts: &Options<'_>) -> bool {
    false
}

/// Without the `exact` feature no pair has a proven translation.
#[cfg(not(feature = "exact"))]
fn run_direct(_sql: &str, plan: &Plan, _opts: &Options<'_>) -> Result<Translated, TranslateError> {
    Err(engines::no_route(plan.engines.0, plan.engines.1))
}

/// The caller's [`crate::engine::Catalog`] as the Exact translation reads it: each column of
/// the target type the catalog gives, seen through the view or, under the native view, of its
/// own source type where the catalog gives one. Under another view a table with a column of
/// its own source type is not found, and `typed` is set.
#[cfg(feature = "exact")]
struct ScanCatalog<'a> {
    catalog: &'a dyn crate::engine::Catalog,
    /// Whether a column may have its own source type (the native view).
    typed_ok: bool,
    typed: std::cell::Cell<bool>,
}

#[cfg(feature = "exact")]
impl crate::engine::Catalog for ScanCatalog<'_> {
    fn schema(&self, name: &str) -> Option<String> {
        self.catalog.schema(name)
    }

    fn table(&self, schema: &str, name: &str) -> Option<crate::engine::Table> {
        let table = self.catalog.table(schema, name)?;
        if !self.typed_ok && table.columns.iter().any(|c| c.source_type.is_some()) {
            self.typed.set(true);
            return None;
        }
        Some(table)
    }
}

/// `Unsupported` `construct`, naming `to`.
pub(crate) fn unsupported(construct: impl Into<String>, to: Engine) -> TranslateError {
    TranslateError::Unsupported {
        construct: construct.into(),
        target: to.name().to_string(),
    }
}

#[cfg(all(test, feature = "sqlrender", feature = "exact"))]
mod tests {
    use super::Stage::*;
    use super::*;
    use crate::engine::{views, Catalog, Column, NameScope, OutputNames, Table};

    /// Schema `CDM` with `PERSON(PERSON_ID INTEGER)`, found ignoring case.
    struct Cdm;

    impl Catalog for Cdm {
        fn schema(&self, name: &str) -> Option<String> {
            name.eq_ignore_ascii_case("cdm").then(|| "CDM".to_string())
        }

        fn table(&self, schema: &str, name: &str) -> Option<Table> {
            (schema == "CDM" && name.eq_ignore_ascii_case("person")).then(|| Table {
                name: "PERSON".to_string(),
                columns: vec![Column {
                    name: "PERSON_ID".to_string(),
                    target_type: "INTEGER".to_string(),
                    source_type: None,
                }],
            })
        }
    }

    fn traced(sql: &str, from: Engine, to: Engine, opts: &Options<'_>) -> Vec<Stage> {
        let plan = plan(from, to, opts.mode, opts).expect("a plan");
        trace(sql, &plan, opts)
    }

    fn count(trace: &[Stage], stage: Stage) -> usize {
        trace.iter().filter(|&&s| s == stage).count()
    }

    #[test]
    fn stages_run_in_order() {
        let hooked = [
            Split,
            Protect,
            Parse,
            SourceNormalise,
            Target,
            Generate,
            Bind,
        ];
        let compatible = Options::compatible(TranslateOptions::default());
        assert_eq!(
            traced(
                "SELECT a FROM t",
                Engine::SqlServer,
                Engine::DuckDb,
                &compatible
            ),
            hooked
        );
        let preserving = Options::preserving(TranslateOptions::default());
        assert_eq!(
            traced(
                "SELECT 1 FROM DUMMY",
                Engine::Hana,
                Engine::PostgreSql,
                &preserving
            ),
            hooked
        );
        let exact = Options {
            mode: Mode::Exact,
            catalog: Some(&Cdm),
            view: &views::TREX_HANA_SCAN,
            names: NameScope {
                catalog_alias: Some("h".to_string()),
                default_schema: None,
            },
            output: OutputNames::Positional,
            ..Options::default()
        };
        assert_eq!(
            traced(
                "SELECT p.person_id FROM h.cdm.person p",
                Engine::DuckDb,
                Engine::Hana,
                &exact
            ),
            [
                Split,
                Protect,
                Parse,
                SourceNormalise,
                Semantic,
                Target,
                Generate,
                Bind
            ]
        );
    }

    /// A pair absent from its source's `exact_to` (DuckDB to Snowflake) has no Exact route: with
    /// [`Fallback::Preserving`] it runs `Preserving`, else it is `Unsupported`.
    #[test]
    fn a_pair_without_exact_to_runs_preserving() {
        let side = engines::source_side(Engine::DuckDb).expect("DuckDB reads");
        assert!(side.exact(Engine::Snowflake).is_none());
        let opts = Options {
            mode: Mode::Exact,
            catalog: Some(&Cdm),
            fallback: Fallback::Preserving,
            ..Options::default()
        };
        let t = crate::engine::translate(
            "SELECT person_id FROM cdm.person",
            Engine::DuckDb,
            Engine::Snowflake,
            &opts,
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(t.mode, Mode::Preserving);
        let declined = Options {
            fallback: Fallback::Decline,
            ..opts
        };
        assert!(matches!(
            crate::engine::translate(
                "SELECT person_id FROM cdm.person",
                Engine::DuckDb,
                Engine::Snowflake,
                &declined
            ),
            Err(TranslateError::Unsupported { .. })
        ));
    }

    /// HANA to DuckDB is proven with the output named as written: positional names decline.
    #[test]
    fn exact_to_pins_the_output_names() {
        let opts = Options {
            mode: Mode::Exact,
            catalog: Some(&Cdm),
            view: &views::NATIVE,
            output: OutputNames::Positional,
            ..Options::default()
        };
        assert_eq!(
            crate::engine::translate(
                "SELECT PERSON_ID FROM CDM.PERSON",
                Engine::Hana,
                Engine::DuckDb,
                &opts
            ),
            Err(TranslateError::Unsupported {
                construct: "HANA to DuckDB with positional output names (Exact names them as \
                            written)"
                    .to_string(),
                target: Engine::DuckDb.name().to_string(),
            })
        );
    }

    /// The Exact stages never run for a pair without a proven translation, even in a release
    /// build.
    #[test]
    fn direct_stages_refuse_another_pair() {
        let opts = Options {
            mode: Mode::Exact,
            catalog: Some(&Cdm),
            ..Options::default()
        };
        let plan = new_plan(
            Engine::DuckDb,
            Engine::Snowflake,
            Mode::Exact,
            Stages::direct(),
        );
        assert_eq!(
            run("SELECT 1", &plan, &opts),
            Err(TranslateError::Engine(
                "internal error: the Exact stages planned for DuckDB to Snowflake, which has no \
                 proven translation"
                    .to_string()
            ))
        );
    }

    #[test]
    fn fragments_and_expansions_keep_their_stages() {
        let opts = Options::compatible(TranslateOptions::default());
        // An expression fragment: polyglot's T-SQL reader takes it as a statement, so it runs
        // the stages once, without the `SELECT <fragment>` retry.
        let t = traced("ISNULL(a, 0)", Engine::SqlServer, Engine::DuckDb, &opts);
        assert_eq!(
            t,
            [
                Split,
                Protect,
                Parse,
                SourceNormalise,
                Target,
                Generate,
                Bind
            ]
        );
        // DuckDB's one change per `ALTER TABLE`: each part parsed and generated on its own.
        let t = traced(
            "ALTER TABLE t ADD a INT, b INT",
            Engine::SqlServer,
            Engine::DuckDb,
            &opts,
        );
        assert_eq!(count(&t, Parse), 2, "{t:?}");
        assert_eq!(count(&t, Generate), 2, "{t:?}");
        assert_eq!((t.first(), t.last()), (Some(&Split), Some(&Bind)), "{t:?}");
    }
}

/// `taken_param_type` and the pushdown's `DuckDbParamType` conversions take the same types.
#[cfg(all(test, feature = "duckdb-to-hana"))]
mod param_type_tests {
    use super::taken_param_type;
    use crate::engine::NType;
    use crate::DuckDbParamType;

    /// Every `DuckDbParamType`; the match has no wildcard, so a new variant fails to build here.
    fn variants() -> Vec<DuckDbParamType> {
        let all = vec![
            DuckDbParamType::Varchar,
            DuckDbParamType::TinyInt,
            DuckDbParamType::SmallInt,
            DuckDbParamType::Integer,
            DuckDbParamType::BigInt,
            DuckDbParamType::Other,
        ];
        for t in &all {
            match t {
                DuckDbParamType::Varchar
                | DuckDbParamType::TinyInt
                | DuckDbParamType::SmallInt
                | DuckDbParamType::Integer
                | DuckDbParamType::BigInt
                | DuckDbParamType::Other => {}
            }
        }
        all
    }

    #[test]
    fn taken_param_type_matches_duckdb_param_type() {
        // Each DuckDB type's neutral type is taken as it is.
        for v in variants() {
            let n = NType::from(v);
            assert_eq!(taken_param_type(n.clone()), n, "{v:?}");
            assert_eq!(DuckDbParamType::from(n), v, "{v:?}");
        }
        // Any neutral type is taken as the round trip through `DuckDbParamType` gives.
        let mut samples = vec![
            NType::Bool,
            NType::Decimal {
                precision: Some(10),
                scale: Some(2),
            },
            NType::Decimal {
                precision: None,
                scale: None,
            },
            NType::Float { bits: 32 },
            NType::Float { bits: 64 },
            NType::Date,
            NType::Time,
            NType::Timestamp { frac_digits: 6 },
            NType::Opaque("OTHER".to_string()),
            NType::Opaque("UUID".to_string()),
        ];
        for (max_units, fixed) in [
            (None, false),
            (None, true),
            (Some(10), false),
            (Some(10), true),
        ] {
            samples.push(NType::Text { max_units, fixed });
        }
        for bits in [8, 16, 32, 64, 128] {
            for signed in [true, false] {
                samples.push(NType::Int { bits, signed });
            }
        }
        for t in samples {
            assert_eq!(
                taken_param_type(t.clone()),
                NType::from(DuckDbParamType::from(t.clone())),
                "{t:?}"
            );
        }
    }
}
