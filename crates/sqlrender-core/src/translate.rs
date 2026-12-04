//! The public translate pipeline: validate, split, hints, per-statement AST translation.

use crate::ast::{self, TransformCtx};
use crate::dialect::{supported_dialects, TargetDialect};
use crate::error::TranslateError;
use crate::hints;
use crate::options::{global_session_id, temp_prefix, validate_session_id, TranslateOptions};
use crate::split::split_sql_terminated;
use std::cell::Cell;
use std::panic::{self, UnwindSafe};
use std::sync::Once;

/// Translates OHDSI SQL (T-SQL with `@params`) into `target`.
///
/// Statements are split as SqlRender's `splitSql` does, translated one by one and joined with
/// `;\n`; the result ends in `;` iff the last input statement did. A statement the target
/// drops entirely (empty translation) is left out, with its `;`.
pub fn translate(
    sql: &str,
    target: TargetDialect,
    opts: &TranslateOptions,
) -> Result<String, TranslateError> {
    let (out, terminated) = translate_statements(sql, target, opts)?;
    Ok(join(&out, terminated))
}

/// The translated statements joined with `;\n`, ending in `;` iff the input did. A statement
/// the target drops (an empty translation, such as Snowflake's `UPDATE STATISTICS`) leaves no
/// `;` behind: SqlRender's pattern consumes the statement with its terminator.
fn join(out: &[String], terminated: bool) -> String {
    let kept: Vec<&str> = out
        .iter()
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .collect();
    let mut joined = kept.join(";\n");
    // Every statement but the last ended in `;`; so did the last if `terminated`.
    let last_dropped = out.last().is_some_and(String::is_empty);
    if !kept.is_empty() && (terminated || last_dropped) {
        joined.push(';');
    }
    joined
}

/// The translation of each statement of `sql` (split, hints, expansion, AST translation), and
/// whether the last input statement ended in `;`. Shared by [`translate`] and
/// [`crate::transpile()`]`(sql, "ohdsi", …)`.
pub(crate) fn translate_statements(
    sql: &str,
    target: TargetDialect,
    opts: &TranslateOptions,
) -> Result<(Vec<String>, bool), TranslateError> {
    statements_with(sql, &context(target, opts)?)
}

fn statements_with(sql: &str, ctx: &TransformCtx) -> Result<(Vec<String>, bool), TranslateError> {
    let parts = split_sql_terminated(sql);
    let mut out = Vec::with_capacity(parts.len());
    for (i, (stmt, terminated)) in parts.iter().enumerate() {
        out.push(translate_one(stmt, *terminated, ctx, i + 1)?);
    }
    let terminated = parts.last().is_some_and(|(_, terminated)| *terminated);
    Ok((out, terminated))
}

/// Like [`translate`] for exactly one statement; the result has no trailing `;`.
pub fn translate_single_statement(
    sql: &str,
    target: TargetDialect,
    opts: &TranslateOptions,
) -> Result<String, TranslateError> {
    let ctx = context(target, opts)?;
    let parts = split_sql_terminated(sql);
    if parts.len() > 1 {
        return Err(TranslateError::MultipleStatements(format!(
            "SQL contains more than one statement: {sql}"
        )));
    }
    match parts.first() {
        Some((stmt, terminated)) => translate_one(stmt, *terminated, &ctx, 1),
        None => Ok(String::new()),
    }
}

fn context(target: TargetDialect, opts: &TranslateOptions) -> Result<TransformCtx, TranslateError> {
    if !supported_dialects().contains(&target) {
        return Err(TranslateError::UnsupportedDialect(
            target.name().to_string(),
        ));
    }
    any_context(target, opts)
}

/// [`context`] without the check that `target` is supported.
fn any_context(
    target: TargetDialect,
    opts: &TranslateOptions,
) -> Result<TransformCtx, TranslateError> {
    let session_id = match &opts.session_id {
        Some(id) => {
            validate_session_id(id)?;
            id.clone()
        }
        None => global_session_id().to_string(),
    };
    Ok(TransformCtx {
        session_id,
        temp_prefix: temp_prefix(opts),
        target,
        statement: String::new(),
        hints: Vec::new(),
        terminated: false,
    })
}

/// [`translate`] for any target that has a profile, supported or not (unit tests of targets
/// still being brought up).
#[cfg(test)]
pub(crate) fn translate_any_target(
    sql: &str,
    target: TargetDialect,
    opts: &TranslateOptions,
) -> Result<String, TranslateError> {
    let (out, terminated) = statements_with(sql, &any_context(target, opts)?)?;
    Ok(join(&out, terminated))
}

fn translate_one(
    stmt: &str,
    terminated: bool,
    ctx: &TransformCtx,
    n: usize,
) -> Result<String, TranslateError> {
    let (hint_lines, body) = hints::extract_hints(stmt);
    let translated = if body.trim().is_empty() {
        String::new()
    } else {
        let ctx = TransformCtx {
            hints: hint_lines.clone(),
            terminated,
            ..ctx.clone()
        };
        guarded(|| ast::translate_statement(&body, &ctx, n))??
    };
    Ok(hints::reattach(&hint_lines, translated))
}

/// Test hook: one statement through the `"ohdsi"` dialect with an empty OHDSI pipeline.
#[doc(hidden)]
pub fn __translate_statement_empty_pipeline(
    stmt: &str,
    target: TargetDialect,
) -> Result<String, TranslateError> {
    let ctx = context(target, &TranslateOptions::default())?;
    guarded(|| ast::translate_statement_with(stmt, &ctx, ast::Pipeline::EMPTY, 1))?
}

thread_local! {
    static GUARD_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// Runs `f`, turning a panic into [`TranslateError::Engine`] so it never aborts the host.
/// The default panic message is not printed for panics caught here.
#[doc(hidden)]
pub fn guarded<T>(f: impl FnOnce() -> T + UnwindSafe) -> Result<T, TranslateError> {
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
