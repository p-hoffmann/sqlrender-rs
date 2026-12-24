//! R bindings for sqlrender-core, called by the R functions in `R/`.
//!
//! Every function here is internal to the package: the exported R API (SqlRender's names and
//! arguments) is written in R and calls these. None of them adds translation behaviour; each one
//! converts its arguments and calls sqlrender-core.
//!
//! Errors do not unwind through R: a function that can fail returns either its value or an
//! object of class `sqlrenderrs_error` carrying the core's message, and the R side turns that
//! into an R error. Every call into the core goes through `sqlrender_core::bindings` (shared with
//! the JNI library) and runs under its `guarded_call`: a panic becomes such an error too
//! (extendr's own `catch_unwind` around each wrapper is the backstop), and deeply nested SQL
//! gets enough stack whatever is left of R's.
//!
//! Strings arrive as UTF-8: the R side converts its arguments with `enc2utf8()` first, as
//! extendr reads a `&str` from R's bytes without checking them.

use extendr_api::prelude::*;
use sqlrender_core::bindings;
use sqlrender_core::TargetDialect;

/// The error object the R side recognises: `list(message = msg)` of class `sqlrenderrs_error`.
fn error_robj(message: String) -> Robj {
    let mut err = list!(message = message);
    err.set_class(["sqlrenderrs_error"])
        .expect("setting a class on a fresh list");
    err.into()
}

/// A binding call's outcome for R: the value, or the error object.
fn to_robj<T: Into<Robj>>(result: bindings::Result<T>) -> Robj {
    match result {
        Ok(value) => value.into(),
        Err(message) => error_robj(message),
    }
}

fn option(value: Nullable<String>) -> Option<String> {
    match value {
        Nullable::NotNull(v) => Some(v),
        Nullable::Null => None,
    }
}

/// `translate(sql, target)`; `temp_schema` and `session_id` may be `NULL`.
/// @noRd
#[extendr]
fn rs_translate(
    sql: &str,
    target: &str,
    temp_schema: Nullable<String>,
    session_id: Nullable<String>,
) -> Robj {
    let opts = bindings::options(option(temp_schema), option(session_id));
    to_robj(bindings::translate(sql, target, &opts))
}

/// `translate_single_statement(sql, target)`; `temp_schema` and `session_id` may be `NULL`.
/// @noRd
#[extendr]
fn rs_translate_single(
    sql: &str,
    target: &str,
    temp_schema: Nullable<String>,
    session_id: Nullable<String>,
) -> Robj {
    let opts = bindings::options(option(temp_schema), option(session_id));
    to_robj(bindings::translate_single(sql, target, &opts))
}

/// `render(sql, params)` with the parameters as two parallel character vectors.
/// @noRd
#[extendr]
fn rs_render(sql: &str, names: Vec<String>, values: Vec<String>) -> Robj {
    to_robj(bindings::render(sql, &names, &values))
}

/// `render_check(sql, params)`: a warning for each parameter that does not occur in `sql`.
/// The values are not used, as in SqlRender.
/// @noRd
#[extendr]
fn rs_render_check(sql: &str, names: Vec<String>, _values: Vec<String>) -> Robj {
    to_robj(bindings::render_check(sql, &names))
}

/// `split_sql(sql)`.
/// @noRd
#[extendr]
fn rs_split(sql: &str) -> Robj {
    to_robj(bindings::split(sql))
}

/// `translate_check(sql, target)`: SqlRender's warnings about too long table names.
/// @noRd
#[extendr]
fn rs_translate_check(sql: &str, target: &str) -> Robj {
    to_robj(bindings::translate_check(sql, target))
}

/// The supported dialect names, in `TargetDialect::all()` order (SqlRender's order).
/// @noRd
#[extendr]
fn rs_supported() -> Robj {
    to_robj(bindings::guarded_call(|| {
        let supported = sqlrender_core::supported_dialects();
        Ok(TargetDialect::all()
            .iter()
            .filter(|d| supported.contains(d))
            .map(|d| d.name().to_string())
            .collect::<Vec<String>>())
    }))
}

/// The global session id. SqlRender's `getTempTablePrefix()` takes no target and returns it;
/// it equals `temp_table_prefix(<a target that emulates temp tables>, None)`.
/// @noRd
#[extendr]
fn rs_temp_prefix() -> Robj {
    to_robj(bindings::guarded_call(|| {
        Ok(sqlrender_core::global_session_id().to_string())
    }))
}

/// `bindings::translate_between(sql, from, to, mode, catalog, param_types, param_style)`: the
/// statements, then `binds=<comma list>`, `columns=<n or empty>`, `terminated=<true|false>`,
/// `mode=<name>` and `admits=<used:ascii:max,…>`.
/// `catalog` holds one `"schema\ttable\tcolumn\ttype[\tsource_type]"` per column,
/// `param_types` the neutral type names; all may be empty. A blank `param_style` is the core's
/// default (the target's own style in `exact`).
/// @noRd
#[extendr]
fn rs_translate_between(
    sql: &str,
    from: &str,
    to: &str,
    mode: &str,
    catalog: Vec<String>,
    param_types: Vec<String>,
    param_style: &str,
) -> Robj {
    to_robj(bindings::translate_between(
        sql,
        from,
        to,
        mode,
        &catalog,
        &param_types,
        Some(param_style),
    ))
}

/// Test hook: panics inside the core's guard, so the tests can check that a panic becomes an R
/// error and does not abort the R session.
/// @noRd
#[extendr]
fn rs_test_panic() -> Robj {
    to_robj(bindings::guarded_call::<String>(|| panic!("test panic")))
}

extendr_module! {
    mod SqlRenderRs;
    fn rs_translate;
    fn rs_translate_single;
    fn rs_translate_between;
    fn rs_render;
    fn rs_render_check;
    fn rs_split;
    fn rs_translate_check;
    fn rs_supported;
    fn rs_temp_prefix;
    fn rs_test_panic;
}
