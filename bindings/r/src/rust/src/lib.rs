//! R bindings for sqlrender-core, called by the R functions in `R/`.
//!
//! Every function here is internal to the package: the exported R API (SqlRender's names and
//! arguments) is written in R and calls these. None of them adds translation behaviour; each one
//! converts its arguments and calls sqlrender-core.
//!
//! Errors do not unwind through R: a function that can fail returns either its value or an
//! object of class `sqlrenderrs_error` carrying the core's message, and the R side turns that
//! into an R error. Every call into the core runs under `sqlrender_core::guarded`, so a panic
//! becomes such an error too (extendr's own `catch_unwind` around each wrapper is the backstop).
//!
//! Strings arrive as UTF-8: the R side converts its arguments with `enc2utf8()` first, as
//! extendr reads a `&str` from R's bytes without checking them.

use extendr_api::prelude::*;
use sqlrender_core::{TargetDialect, TranslateOptions};
use std::panic::AssertUnwindSafe;

/// The error object the R side recognises: `list(message = msg)` of class `sqlrenderrs_error`.
fn error_robj(message: String) -> Robj {
    let mut err = list!(message = message);
    err.set_class(["sqlrenderrs_error"])
        .expect("setting a class on a fresh list");
    err.into()
}

/// Runs `f` under the core's panic guard and converts its outcome for R.
fn call<T: Into<Robj>>(f: impl FnOnce() -> std::result::Result<T, String>) -> Robj {
    match sqlrender_core::guarded(AssertUnwindSafe(f)) {
        Ok(Ok(value)) => value.into(),
        Ok(Err(message)) => error_robj(message),
        Err(panic) => error_robj(panic.to_string()),
    }
}

fn dialect(name: &str) -> std::result::Result<TargetDialect, String> {
    TargetDialect::from_name(name).map_err(|e| e.to_string())
}

fn options(temp_schema: Nullable<String>, session_id: Nullable<String>) -> TranslateOptions {
    let mut opts = TranslateOptions::new();
    if let Nullable::NotNull(schema) = temp_schema {
        opts = opts.with_temp_emulation_schema(schema);
    }
    if let Nullable::NotNull(id) = session_id {
        opts = opts.with_session_id(id);
    }
    opts
}

fn params<'a>(
    names: &'a [String],
    values: &'a [String],
) -> std::result::Result<Vec<(&'a str, &'a str)>, String> {
    if names.len() != values.len() {
        return Err(format!(
            "{} parameter names but {} values",
            names.len(),
            values.len()
        ));
    }
    Ok(names
        .iter()
        .map(String::as_str)
        .zip(values.iter().map(String::as_str))
        .collect())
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
    call(|| {
        sqlrender_core::translate(sql, dialect(target)?, &options(temp_schema, session_id))
            .map_err(|e| e.to_string())
    })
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
    call(|| {
        sqlrender_core::translate_single_statement(
            sql,
            dialect(target)?,
            &options(temp_schema, session_id),
        )
        .map_err(|e| e.to_string())
    })
}

/// `render(sql, params)` with the parameters as two parallel character vectors.
/// @noRd
#[extendr]
fn rs_render(sql: &str, names: Vec<String>, values: Vec<String>) -> Robj {
    call(|| sqlrender_core::render(sql, &params(&names, &values)?).map_err(|e| e.to_string()))
}

/// `render_check(sql, params)`: a warning for each parameter that does not occur in `sql`.
/// @noRd
#[extendr]
fn rs_render_check(sql: &str, names: Vec<String>, values: Vec<String>) -> Robj {
    call(|| Ok(sqlrender_core::render_check(sql, &params(&names, &values)?)))
}

/// `split_sql(sql)`.
/// @noRd
#[extendr]
fn rs_split(sql: &str) -> Robj {
    call(|| Ok(sqlrender_core::split_sql(sql)))
}

/// `translate_check(sql, target)`: SqlRender's warnings about too long table names.
/// @noRd
#[extendr]
fn rs_translate_check(sql: &str, target: &str) -> Robj {
    call(|| Ok(sqlrender_core::translate_check(sql, dialect(target)?)))
}

/// The supported dialect names, in `TargetDialect::all()` order (SqlRender's order).
/// @noRd
#[extendr]
fn rs_supported() -> Robj {
    call(|| {
        let supported = sqlrender_core::supported_dialects();
        Ok(TargetDialect::all()
            .iter()
            .filter(|d| supported.contains(d))
            .map(|d| d.name().to_string())
            .collect::<Vec<String>>())
    })
}

/// The global session id. SqlRender's `getTempTablePrefix()` takes no target and returns it;
/// it equals `temp_table_prefix(<a target that emulates temp tables>, None)`.
/// @noRd
#[extendr]
fn rs_temp_prefix() -> Robj {
    call(|| Ok(sqlrender_core::global_session_id().to_string()))
}

/// Test hook: panics, inside the core's guard when `guarded` is `TRUE`, otherwise straight into
/// extendr's wrapper, so the tests can check that neither aborts the R session.
/// @noRd
#[extendr]
fn rs_test_panic(guarded: bool) -> Robj {
    if guarded {
        call::<String>(|| panic!("test panic"))
    } else {
        panic!("test panic outside the guard")
    }
}

extendr_module! {
    mod SqlRenderRs;
    fn rs_translate;
    fn rs_translate_single;
    fn rs_render;
    fn rs_render_check;
    fn rs_split;
    fn rs_translate_check;
    fn rs_supported;
    fn rs_temp_prefix;
    fn rs_test_panic;
}
