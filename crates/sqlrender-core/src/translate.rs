//! The public translate entry points, over the staged pipeline (`ast::pipeline`), and the
//! guard around every entry into polyglot.

#[cfg(feature = "sqlrender")]
use crate::ast::pipeline::{self, Kept};
#[cfg(feature = "sqlrender")]
use crate::dialect::TargetDialect;
#[cfg(feature = "sqlrender")]
use crate::engine::{Engine, Mode, Options};
use crate::error::TranslateError;
#[cfg(feature = "sqlrender")]
use crate::options::{global_session_id, temp_prefix, validate_session_id, TranslateOptions};
#[cfg(feature = "sqlrender")]
use crate::split::split_sql_terminated;
use std::cell::Cell;
use std::panic::{self, UnwindSafe};
use std::sync::Once;

#[cfg(feature = "sqlrender")]
/// Translates OHDSI SQL (T-SQL with `@params`) into `target`.
///
/// Statements are split as SqlRender's `splitSql` does, translated one by one and joined with
/// `;\n`; the result ends in `;` iff the last input statement did. A statement the target
/// drops entirely (such as Snowflake's `UPDATE STATISTICS`) is left out together with its `;`.
pub fn translate(
    sql: &str,
    target: TargetDialect,
    opts: &TranslateOptions,
) -> Result<String, TranslateError> {
    let opts = Options::compatible(opts.clone());
    let plan = pipeline::plan(Engine::SqlServer, target, Mode::Compatible, &opts)?;
    Ok(pipeline::run(sql, &plan, &opts)?.joined())
}

#[cfg(feature = "sqlrender")]
/// Translates `sql`, written in the dialect of the engine named `source`, into the dialect
/// named `target` (SqlRender's names, see [`TargetDialect`]).
///
/// `source` is the [`Engine::name`] (any case) of an engine with a source side:
/// `"sql server"`, `"hana"`, `"duckdb"`, `"postgresql"` or `"oracle"`; any other is
/// [`TranslateError::UnknownDialect`], listing them. `"sql server"` is OHDSI SQL, translated
/// exactly as [`translate`] does it. `"hana"` is SAP HANA SQL: statements are split and joined
/// as [`translate`] does it, and each is read by the HANA dialect and written for the target
/// without SqlRender's rules. A HANA construct without a verified translation for the target is
/// [`TranslateError::Unsupported`]; it is never passed through. `"duckdb"`, `"postgresql"` and
/// `"oracle"` input is [`TranslateError::Unsupported`] here for every known target, and for
/// `"hana"` where the source has an `Exact` pair to it: it translates in `Exact` mode only,
/// with the target's catalog (DuckDB to HANA through [`crate::translate_duckdb_to_hana()`]).
/// An unknown target is [`TranslateError::UnknownDialect`], whatever the source.
pub fn translate_from(
    sql: &str,
    source: &str,
    target: &str,
    opts: &TranslateOptions,
) -> Result<String, TranslateError> {
    use crate::ast::engines::{self, Route, Targets};
    let (from, side) = engines::source_named(source)?;
    // A SqlRender name, or one of the source's other targets (HANA, for DuckDB input).
    let to = TargetDialect::from_name(target).or_else(|e| match TargetDialect::lookup(target) {
        Ok(to) if side.exact(to).is_some() => Ok(to),
        _ => Err(e),
    })?;
    let route = match engines::route(from, to, None) {
        Ok(route) => route,
        // A source with verified targets only declines each statement for another target
        // itself: blank input still translates, and the options are checked first.
        Err(_) if matches!(side.preserving_to, Targets::Only(_)) => Route::Preserving,
        Err(e) => return Err(as_written(e, target)),
    };
    match route {
        Route::Compatible => translate(sql, to, opts),
        Route::Preserving => {
            let opts = Options::preserving(opts.clone());
            let plan = pipeline::plan(from, to, Mode::Preserving, &opts)?;
            Ok(pipeline::run(sql, &plan, &opts)?.joined())
        }
        // Exact needs the target's catalog, which this function does not take (DuckDB to
        // HANA: `translate_duckdb_to_hana`).
        // A source without a `no_route` text of its own (PostgreSQL, Oracle) has Exact routes:
        // say so, and where they run, not that the pair has no route.
        Route::Exact if side.no_route.is_none() => Err(TranslateError::Unsupported {
            construct: format!(
                "{} input (Exact only: translate_between with the target's catalog)",
                engines::profile(from).display
            ),
            target: target.to_string(),
        }),
        Route::Exact => Err(as_written(engines::no_route(from, to), target)),
    }
}

#[cfg(feature = "sqlrender")]
/// `e`, an [`TranslateError::Unsupported`] naming the target, naming it as the caller wrote it.
fn as_written(e: TranslateError, target: &str) -> TranslateError {
    match e {
        TranslateError::Unsupported { construct, .. } => TranslateError::Unsupported {
            construct,
            target: target.to_string(),
        },
        e => e,
    }
}

#[cfg(feature = "sqlrender")]
/// The Preserving translation of each statement of `sql`, read as `from`'s SQL (split as
/// [`translate`] splits), and whether the last input statement ended in `;`. HANA's is the one
/// verified Preserving reader. For [`crate::transpile()`]`(sql, "hana", …)`.
pub(crate) fn preserving_statements(
    from: Engine,
    sql: &str,
    target: TargetDialect,
    opts: &TranslateOptions,
) -> Result<(Vec<String>, bool), TranslateError> {
    let opts = Options::preserving(opts.clone());
    let plan = pipeline::plan(from, target, Mode::Preserving, &opts)?;
    let (out, terminated) = pipeline::statements(sql, &plan, &opts)?;
    Ok((out.into_iter().flatten().collect(), terminated))
}

#[cfg(feature = "sqlrender")]
/// The translation of each statement of OHDSI `sql` for `target` (split, hints, expansion,
/// AST translation), without the statements the target drops, and whether the last input
/// statement ended in `;`. Each string is what [`translate_single_statement`] gives for that
/// statement: no trailing `;`, except after an Oracle PL/SQL block's `END`. Used by
/// [`crate::transpile()`]`(sql, "ohdsi", …)`.
pub(crate) fn translate_statements(
    sql: &str,
    target: TargetDialect,
    opts: &TranslateOptions,
) -> Result<(Vec<String>, bool), TranslateError> {
    let (out, terminated) = compatible_statements(sql, target, opts)?;
    let out = out
        .into_iter()
        .flatten()
        .map(|s| block_terminated(s, target))
        .collect();
    Ok((out, terminated))
}

#[cfg(feature = "sqlrender")]
/// The `Compatible` pipeline's statements of OHDSI `sql` for `target` (a dropped statement is
/// `None`), and whether the last input statement ended in `;`.
fn compatible_statements(
    sql: &str,
    target: TargetDialect,
    opts: &TranslateOptions,
) -> Result<(Vec<Kept>, bool), TranslateError> {
    let opts = Options::compatible(opts.clone());
    let plan = pipeline::plan(Engine::SqlServer, target, Mode::Compatible, &opts)?;
    pipeline::statements(sql, &plan, &opts)
}

#[cfg(feature = "sqlrender")]
/// `s` with the `;` a PL/SQL block's `END` needs on Oracle (SqlRender's `splitSql` keeps it).
fn block_terminated(mut s: String, target: TargetDialect) -> String {
    if target == TargetDialect::Oracle && crate::ast::ends_in_plsql_block(&s) {
        s.push(';');
    }
    s
}

#[cfg(feature = "sqlrender")]
/// Like [`translate`] for exactly one statement; the result has no trailing `;`, except that
/// an Oracle PL/SQL block keeps the `;` after its `END` (as SqlRender's `splitSql` does). A
/// statement the target drops entirely (such as Snowflake's `UPDATE STATISTICS`) gives `""`.
pub fn translate_single_statement(
    sql: &str,
    target: TargetDialect,
    opts: &TranslateOptions,
) -> Result<String, TranslateError> {
    // The options and the target are checked first.
    context(target, opts)?;
    if split_sql_terminated(sql).len() > 1 {
        return Err(TranslateError::MultipleStatements(format!(
            "SQL contains more than one statement: {sql}"
        )));
    }
    // A dropped statement is empty here: there is no `;` to leave out.
    let (out, _) = compatible_statements(sql, target, opts)?;
    let out = out.into_iter().next().flatten().unwrap_or_default();
    Ok(block_terminated(out, target))
}

#[cfg(feature = "sqlrender")]
/// The error for OHDSI SQL or HANA input to `target`, which is not a SqlRender dialect (HANA).
pub(crate) fn not_a_sqlrender_target(target: Engine) -> TranslateError {
    TranslateError::Unsupported {
        construct: "OHDSI SQL or HANA input (HANA is a target of DuckDB input only)".to_string(),
        target: target.name().to_string(),
    }
}

#[cfg(feature = "sqlrender")]
/// The per-call context of the OHDSI and HANA paths for `target`: its session id checked, its
/// temp prefix. A target that is not a SqlRender dialect is [`not_a_sqlrender_target`].
pub(crate) fn context(
    target: TargetDialect,
    opts: &TranslateOptions,
) -> Result<crate::ast::TransformCtx, TranslateError> {
    if crate::ast::engines::profile(target).target.is_none() {
        return Err(not_a_sqlrender_target(target));
    }
    let session_id = match &opts.session_id {
        Some(id) => {
            validate_session_id(id)?;
            id.clone()
        }
        None => global_session_id().to_string(),
    };
    Ok(crate::ast::TransformCtx {
        session_id,
        temp_prefix: temp_prefix(opts),
        target,
        statement: String::new(),
        hints: Vec::new(),
        terminated: false,
        fragment: false,
    })
}

/// [`translate`] for any target that has a profile, supported or not (unit tests of targets
/// still being brought up; [`translate`] itself does not check).
#[cfg(all(test, feature = "sqlrender"))]
pub(crate) fn translate_any_target(
    sql: &str,
    target: TargetDialect,
    opts: &TranslateOptions,
) -> Result<String, TranslateError> {
    translate(sql, target, opts)
}

#[cfg(feature = "sqlrender")]
/// Test hook: one statement through the `"ohdsi"` dialect with no OHDSI transform
/// (`Stages::EMPTY`).
#[doc(hidden)]
pub fn __translate_statement_empty_pipeline(
    stmt: &str,
    target: TargetDialect,
) -> Result<String, TranslateError> {
    let ctx = context(target, &TranslateOptions::default())?;
    let plan = pipeline::ohdsi_plan(target, pipeline::Stages::EMPTY);
    guarded(|| crate::ast::translate_statement_with(stmt, &ctx, &plan, 1))?
}

thread_local! {
    static GUARD_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// Runs `f`, an entry into polyglot, turning a panic into [`TranslateError::Engine`] so it
/// never aborts the host. The default panic message is not printed for panics caught here. `f`
/// runs with at least polyglot's red zone of stack, on a new stack segment if the calling
/// thread has less left (see `stack.rs`); polyglot grows the stack from there, so a deeply
/// nested statement cannot overflow the caller's stack.
#[doc(hidden)]
pub fn guarded<T>(f: impl FnOnce() -> T + UnwindSafe) -> Result<T, TranslateError> {
    // Inside the catch, so a failure to allocate the segment (a panic in `stacker`) is caught.
    guarded_on_this_stack(|| crate::stack::grow(f))
}

/// [`guarded`] on the calling thread's stack, never switching: for calls that do not enter
/// polyglot (or enter it only through [`guarded`]).
pub(crate) fn guarded_on_this_stack<T>(
    f: impl FnOnce() -> T + UnwindSafe,
) -> Result<T, TranslateError> {
    install_quiet_hook();
    GUARD_DEPTH.with(|d| d.set(d.get() + 1));
    let res = panic::catch_unwind(f);
    GUARD_DEPTH.with(|d| d.set(d.get() - 1));
    res.map_err(|payload| {
        let msg = payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".to_string());
        TranslateError::Engine(format!("panic in SQL engine: {msg}"))
    })
}

/// Wraps the current panic hook once: panics inside [`guarded`] on this thread are silent,
/// all others go to the previous hook.
fn install_quiet_hook() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let prev = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if GUARD_DEPTH.with(|d| d.get()) == 0 {
                prev(info);
            }
        }));
    });
}
