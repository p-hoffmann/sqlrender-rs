//! The public translate pipeline: validate, split, hints, per-statement AST translation.

#[cfg(any(feature = "sqlrender", feature = "duckdb-to-hana"))]
use crate::ast;
#[cfg(feature = "sqlrender")]
use crate::ast::TransformCtx;
#[cfg(feature = "sqlrender")]
use crate::dialect::{SourceDialect, TargetDialect};
use crate::error::TranslateError;
#[cfg(feature = "sqlrender")]
use crate::hints;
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
    let (out, terminated) = statements_with(sql, &context(target, opts)?)?;
    Ok(join(&out, terminated))
}

#[cfg(feature = "sqlrender")]
/// Translates `sql`, written in the dialect named `source` (see [`SourceDialect`]), into the
/// dialect named `target` (SqlRender's names, see [`TargetDialect`]).
///
/// `"sql server"` is OHDSI SQL, translated exactly as [`translate`] does it. `"hana"` is SAP
/// HANA SQL: statements are split and joined as [`translate`] does it, and each is read by the
/// HANA dialect and written for the target without SqlRender's rules. A HANA construct without
/// a verified translation for the target is [`TranslateError::Unsupported`]; it is never passed
/// through. `"duckdb"` input is [`TranslateError::Unsupported`] here for `"hana"` and every
/// known target: it translates to HANA only, through [`crate::translate_duckdb_to_hana()`]. An
/// unknown target is [`TranslateError::UnknownDialect`], whatever the source.
pub fn translate_from(
    sql: &str,
    source: &str,
    target: &str,
    opts: &TranslateOptions,
) -> Result<String, TranslateError> {
    use crate::ast::engines::{self, Route, Targets};
    let source: SourceDialect = source.parse()?;
    let (from, side) =
        engines::source_named(source.name()).expect("every source dialect has a source side");
    // A SqlRender name, or one of the source's other targets (HANA, for DuckDB input).
    let to = TargetDialect::from_name(target).or_else(|e| match TargetDialect::lookup(target) {
        Ok(to) if side.exact_to.contains(&to) => Ok(to),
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
            let (out, terminated) = preserving_statements(from, sql, to, opts)?;
            let out: Vec<Translated> = out.into_iter().map(Some).collect();
            Ok(join(&out, terminated))
        }
        // Exact needs the target's catalog, which this function does not take (DuckDB to
        // HANA: `translate_duckdb_to_hana`).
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
/// verified Preserving reader ([`hana_statements`]). Used by [`translate_from`] and
/// [`crate::transpile()`].
pub(crate) fn preserving_statements(
    from: crate::engine::Engine,
    sql: &str,
    target: TargetDialect,
    opts: &TranslateOptions,
) -> Result<(Vec<String>, bool), TranslateError> {
    match from {
        crate::engine::Engine::Hana => hana_statements(sql, target, opts),
        other => unreachable!("{} has no verified Preserving reader", other.name()),
    }
}

#[cfg(feature = "duckdb-to-hana")]
/// Translates one DuckDB query into SAP HANA SQL that returns the same rows, for running the
/// query on HANA instead of on DuckDB.
///
/// `catalog_alias` is the name the HANA database is attached under in DuckDB (`h` in
/// `h.cdm.person`); every table must be in it, as `<catalog_alias>.<schema>.<table>`, or, with
/// a `default_schema` (the DuckDB session's default is that catalog and schema), as
/// `<schema>.<table>` or `<table>`. A `WITH` query's own names are its own. `catalog` gives
/// HANA's spelling of each schema, table and column, and each column's type; DuckDB matches
/// names ignoring case.
///
/// With a `default_schema`, a one- or two-part name is taken to be a HANA table, but DuckDB
/// may resolve it otherwise: a temporary table of the session with that name comes first, and
/// `x.t` may be table `t` of a DuckDB catalog `x` (`temp`, `system`, `memory`, or another
/// attached database). The caller must rule both out (or pass no `default_schema`); this
/// function cannot see DuckDB's session.
///
/// The result's select list is exactly [`crate::PushdownSql::columns`] items, aliased `"c1"` …
/// `"cN"` in order; `*` and `t.*` are expanded from `catalog`. Anything without a translation
/// known to give DuckDB's result (another statement kind, another catalog, a parameter, a
/// function, a comparison of operands DuckDB and HANA convert differently, …) is
/// [`TranslateError::Unsupported`], with `target` `"hana"`. For a statement with parameters,
/// see [`translate_duckdb_to_hana_with_params`]; this is that function without any.
///
/// # The caller's part
///
/// "The same rows" holds only when the caller does all of this (trex's pushdown does):
///
/// - DuckDB sees each HANA column with the type trex's HANA scan gives it (`map_hana_type`:
///   `TINYINT` and `SMALLINT` as `SMALLINT`, `REAL` as `FLOAT`, `DECIMAL` and `SMALLDECIMAL` as
///   `DOUBLE`, `DATE`, `TIME`, `SECONDDATE` and `TIMESTAMP` as ISO text). The translation
///   computes what DuckDB computes on those types.
/// - DuckDB binds the statement first (trex: `DESCRIBE`), and a statement it rejects is not
///   pushed down. The translation does not repeat DuckDB's binder: it may translate a statement
///   DuckDB would reject (the select list of an `EXISTS` subquery, for one, is written
///   `SELECT 1`).
/// - Each result column is cast to DuckDB's type of it, from that `DESCRIBE`. HANA's result
///   type may differ where every value converts exactly: HANA's `INTEGER` for DuckDB's `BIGINT`
///   or `HUGEINT`, and a HANA `DECIMAL` returned as it is, which must be converted to `DOUBLE`
///   as trex's scan converts a `DECIMAL` column (hdbconnect's `BigDecimal` to `f64`). The cast
///   must be DuckDB's own `CAST` (trex: `SELECT CAST("c1" AS <type>) …` over the scan): a
///   top-level `CAST(x AS DECIMAL(p, s))` of a `DOUBLE` is returned as that `DOUBLE`, and the
///   caller's cast is the conversion DuckDB would have made (see "Decimal output columns" in
///   the module documentation).
/// - A statement that fails on HANA (a division by zero, for one) is run on DuckDB instead.
/// - The reverse is an accepted difference: where DuckDB fails at run time (an `INTEGER`
///   overflow, a `SUM` past `HUGEINT`), HANA may return a value.
pub fn translate_duckdb_to_hana(
    sql: &str,
    catalog_alias: &str,
    default_schema: Option<&str>,
    catalog: &dyn crate::HanaCatalog,
) -> Result<crate::PushdownSql, TranslateError> {
    translate_duckdb_to_hana_with_params(sql, catalog_alias, default_schema, catalog, &[])
}

#[cfg(feature = "duckdb-to-hana")]
/// [`translate_duckdb_to_hana`] of a statement with parameters `$1`, `$2`, …: `params[i]` is
/// the DuckDB type of `$i+1`.
///
/// # Parameters
///
/// `params` are the types DuckDB binds the parameters to when it runs the statement with the
/// caller's values: the prepared statement's parameter types, or, where DuckDB binds the
/// statement again for a value of another type, that value's type. A parameter of a type other
/// than `VARCHAR`, `TINYINT`, `SMALLINT`, `INTEGER` and `BIGINT`
/// ([`crate::DuckDbParamType::Other`]), a `$n` without a type (`n > params.len()`), `?` and named
/// parameters are [`TranslateError::Unsupported`]. A parameter `params` gives that the
/// statement does not use is ignored.
///
/// The HANA statement writes each parameter as a positional `?` with a cast to its type.
/// [`crate::PushdownSql::binds`] says which parameter each `?` binds, in order (a `$n` written
/// twice binds twice). The values are not known here, so the result also says what they must
/// be ([`crate::PushdownSql::params`]):
///
/// - On every execution, before binding, the caller MUST check [`crate::PushdownSql::admits`]
///   with that execution's values, and run that execution on DuckDB where it is false. It
///   requires each value to be `NULL` or of its parameter's type and range, a text of at most
///   [`crate::MAX_TEXT_PARAM`] UTF-16 code units (an `NVARCHAR(5000)` on HANA), and an ASCII
///   text for every text parameter of a statement with `upper` (`upper(s) = upper($1)`,
///   `upper($1) = 'A'`, or `$2` anywhere beside an `upper`).
/// - The caller binds the value DuckDB runs the statement with: where DuckDB converts the
///   caller's value to the parameter's type, the converted value, as DuckDB converts it.
/// - A text is bound as a string (`NVARCHAR`), an integer as an integer, `NULL` as `NULL`.
/// - Parameter values never appear in the SQL text, and the translation depends only on their
///   types: one translation serves every set of values it admits.
pub fn translate_duckdb_to_hana_with_params(
    sql: &str,
    catalog_alias: &str,
    default_schema: Option<&str>,
    catalog: &dyn crate::HanaCatalog,
    params: &[crate::DuckDbParamType],
) -> Result<crate::PushdownSql, TranslateError> {
    guarded(std::panic::AssertUnwindSafe(|| {
        ast::duckdb_to_hana::translate(sql, catalog_alias, default_schema, catalog, params)
    }))?
}

#[cfg(feature = "sqlrender")]
/// The translation of each statement of HANA `sql` (split as [`translate`] splits), and
/// whether the last input statement ended in `;`. A blank statement is `""`. HANA's
/// [`preserving_statements`], for [`translate_from`] and [`crate::transpile()`]`(sql, "hana", …)`.
pub(crate) fn hana_statements(
    sql: &str,
    target: TargetDialect,
    opts: &TranslateOptions,
) -> Result<(Vec<String>, bool), TranslateError> {
    let ctx = context(target, opts)?;
    let parts = split_sql_terminated(sql);
    let mut out = Vec::with_capacity(parts.len());
    let mut params = 0;
    for (i, (stmt, _)) in parts.iter().enumerate() {
        out.push(if stmt.trim().is_empty() {
            String::new()
        } else {
            let before = params;
            let (sql, n) = guarded(|| {
                ast::hana_dialect::translate_statement(stmt, &ctx, opts, before, i + 1)
            })??;
            params += n;
            sql
        });
    }
    let terminated = parts.last().is_some_and(|(_, terminated)| *terminated);
    Ok((out, terminated))
}

#[cfg(feature = "sqlrender")]
/// One translated statement. `None`: a non-blank statement the target drops entirely (its
/// translation is empty, such as Snowflake's `UPDATE STATISTICS`); SqlRender's pattern
/// consumes such a statement with its `;`. A blank statement (`;;`) is `Some("")` and keeps its
/// `;`, as before.
type Translated = Option<String>;

#[cfg(feature = "sqlrender")]
/// The translated statements joined with `;\n`, ending in `;` iff the input did; dropped
/// statements are left out with their `;`.
fn join(out: &[Translated], terminated: bool) -> String {
    let kept: Vec<&str> = out.iter().flatten().map(String::as_str).collect();
    let mut joined = kept.join(";\n");
    // Every statement but the last ended in `;`, so a kept statement before a dropped last
    // one still has its `;`.
    let last_dropped = out.last().is_some_and(Option::is_none);
    let ends_in_semicolon = if last_dropped {
        !kept.is_empty()
    } else {
        terminated
    };
    if ends_in_semicolon {
        joined.push(';');
    }
    joined
}

#[cfg(feature = "sqlrender")]
/// The translation of each statement of `sql` (split, hints, expansion, AST translation),
/// without the statements the target drops, and whether the last input statement ended in
/// `;`. Each string is what [`translate_single_statement`] gives for that statement: no
/// trailing `;`, except after an Oracle PL/SQL block's `END`. Used by
/// [`crate::transpile()`]`(sql, "ohdsi", …)`.
pub(crate) fn translate_statements(
    sql: &str,
    target: TargetDialect,
    opts: &TranslateOptions,
) -> Result<(Vec<String>, bool), TranslateError> {
    let (out, terminated) = statements_with(sql, &context(target, opts)?)?;
    let out = out
        .into_iter()
        .flatten()
        .map(|s| block_terminated(s, target))
        .collect();
    Ok((out, terminated))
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
fn statements_with(
    sql: &str,
    ctx: &TransformCtx,
) -> Result<(Vec<Translated>, bool), TranslateError> {
    let parts = split_sql_terminated(sql);
    let mut out = Vec::with_capacity(parts.len());
    for (i, (stmt, terminated)) in parts.iter().enumerate() {
        out.push(translate_one(stmt, *terminated, ctx, i + 1)?);
    }
    let terminated = parts.last().is_some_and(|(_, terminated)| *terminated);
    Ok((out, terminated))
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
    let ctx = context(target, opts)?;
    let parts = split_sql_terminated(sql);
    if parts.len() > 1 {
        return Err(TranslateError::MultipleStatements(format!(
            "SQL contains more than one statement: {sql}"
        )));
    }
    match parts.first() {
        // A dropped statement is empty here: there is no `;` to leave out.
        Some((stmt, terminated)) => {
            let out = translate_one(stmt, *terminated, &ctx, 1)?.unwrap_or_default();
            Ok(block_terminated(out, target))
        }
        None => Ok(String::new()),
    }
}

#[cfg(feature = "sqlrender")]
fn context(target: TargetDialect, opts: &TranslateOptions) -> Result<TransformCtx, TranslateError> {
    if target == TargetDialect::Hana {
        return Err(TranslateError::Unsupported {
            construct: "OHDSI SQL or HANA input (HANA is a target of DuckDB input only)"
                .to_string(),
            target: target.name().to_string(),
        });
    }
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
        fragment: false,
    })
}

/// [`translate`] for any target that has a profile, supported or not (unit tests of targets
/// still being brought up).
#[cfg(all(test, feature = "sqlrender"))]
pub(crate) fn translate_any_target(
    sql: &str,
    target: TargetDialect,
    opts: &TranslateOptions,
) -> Result<String, TranslateError> {
    let (out, terminated) = statements_with(sql, &context(target, opts)?)?;
    Ok(join(&out, terminated))
}

#[cfg(feature = "sqlrender")]
fn translate_one(
    stmt: &str,
    terminated: bool,
    ctx: &TransformCtx,
    n: usize,
) -> Result<Translated, TranslateError> {
    let (hint_lines, body) = hints::extract_hints(stmt);
    let hint_lines = hints::kept(&hint_lines, ctx.target);
    if body.trim().is_empty() {
        return Ok(Some(hints::reattach(&hint_lines, String::new())));
    }
    let ctx = TransformCtx {
        hints: hint_lines.clone(),
        terminated,
        ..ctx.clone()
    };
    let translated = guarded(|| ast::translate_statement(&body, &ctx, n))??;
    if translated.is_empty() && hint_lines.is_empty() {
        return Ok(None);
    }
    Ok(Some(hints::reattach(&hint_lines, translated)))
}

#[cfg(feature = "sqlrender")]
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
