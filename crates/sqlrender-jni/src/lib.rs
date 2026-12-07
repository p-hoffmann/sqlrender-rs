//! JNI library behind the Java binding: the native methods of `org.ohdsi.sql.Native`.
//!
//! The Java class declares them as (Task 5's contract; all `static native`):
//!
//! ```java
//! package org.ohdsi.sql;
//! final class Native {
//!     static native String   translate(String sql, String target, String sessionId, String tempSchema);
//!     static native String   translateSingle(String sql, String target, String sessionId, String tempSchema);
//!     static native String   render(String sql, String[] names, String[] values);
//!     static native String[] renderCheck(String sql, String[] names, String[] values);
//!     static native String[] split(String sql);
//!     static native String[] check(String sql, String target);
//!     static native String   generateSessionId();
//!     static native String   globalSessionId();
//! }
//! ```
//!
//! - `translate`/`translateSingle` call `sqlrender_core::translate` / `translate_single_statement`
//!   with `target` as a SqlRender dialect name. `sessionId` and `tempSchema` may be `null`, which
//!   means "not set" (the global session id; no temp emulation schema).
//! - `render`: `names` and `values` are parallel arrays; `null` means none. Different lengths
//!   are an error.
//! - `renderCheck` is SqlRender's `SqlRender.check(sql, parameters, values)`: one warning for
//!   each name not found as `@name` in `sql`. `values` is not used, as in SqlRender.
//! - `check` is SqlRender's `SqlTranslate.check(sql, targetDialect)` (`translate_check`).
//! - `globalSessionId` backs `getGlobalSessionId` and `getTempTablePrefix`.
//!
//! None of these adds translation behaviour: each converts its arguments and calls
//! sqlrender-core. Strings cross the boundary through `GetStringUTFChars`/`NewStringUTF` with
//! jni's modified-UTF-8 conversion, so any Java string (including supplementary characters)
//! round-trips.
//!
//! Errors: a core error, a `null` where a value is required and a JNI failure throw
//! `java.lang.RuntimeException` whose message is the error text (for a core error, exactly the
//! core's message); the method then returns `null`. Every core call runs under
//! `sqlrender_core::guarded`, so a panic in the engine becomes such an error; `with_env`'s
//! `catch_unwind` is the backstop for any other panic, so no panic unwinds into the JVM.

use jni::errors::ErrorPolicy;
use jni::objects::{JClass, JObjectArray, JString};
use jni::strings::JNIString;
use jni::{jni_str, Env, EnvUnowned};
use sqlrender_core::{TargetDialect, TranslateOptions};
use std::panic::AssertUnwindSafe;

type CoreResult<T> = Result<T, String>;

// ---------------------------------------------------------------------------------------------
// Pure functions behind the exports (unit tested in `tests.rs`).
// ---------------------------------------------------------------------------------------------

/// Stack that must remain before the core runs on the calling thread; below it, `call` switches
/// to a fresh stack of [`STACK_SIZE`]. Java threads can be small (`-Xss`, or a `Thread` created
/// with a stack size), and a native stack overflow on a JVM thread kills the JVM. The values are
/// polyglot's own `stacker` red zones (larger in debug builds, whose frames are larger).
const RED_ZONE: usize = if cfg!(debug_assertions) {
    4 * 1024 * 1024
} else {
    1024 * 1024
};
const STACK_SIZE: usize = 8 * 1024 * 1024;

/// Runs `f` under the core's panic guard, on a stack with at least [`RED_ZONE`] left: a core
/// error or a panic becomes its message.
fn call<T>(f: impl FnOnce() -> CoreResult<T>) -> CoreResult<T> {
    // Cost: a JVM thread has a 1 MiB stack by default, which never has the 1 MiB release red zone
    // left, so in release nearly every call maps (and then unmaps) a fresh 8 MiB stack. That is
    // an mmap/munmap pair per call, small next to a translation, and polyglot's parser would
    // switch stacks on such a thread anyway.
    stacker::maybe_grow(RED_ZONE, STACK_SIZE, || {
        match sqlrender_core::guarded(AssertUnwindSafe(f)) {
            Ok(result) => result,
            Err(panic) => Err(panic.to_string()),
        }
    })
}

fn dialect(name: &str) -> CoreResult<TargetDialect> {
    TargetDialect::from_name(name).map_err(|e| e.to_string())
}

fn options(session_id: Option<String>, temp_schema: Option<String>) -> TranslateOptions {
    let mut opts = TranslateOptions::new();
    if let Some(schema) = temp_schema {
        opts = opts.with_temp_emulation_schema(schema);
    }
    if let Some(id) = session_id {
        opts = opts.with_session_id(id);
    }
    opts
}

fn params<'a>(names: &'a [String], values: &'a [String]) -> CoreResult<Vec<(&'a str, &'a str)>> {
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

fn translate(
    sql: &str,
    target: &str,
    session_id: Option<String>,
    temp_schema: Option<String>,
) -> CoreResult<String> {
    call(|| {
        sqlrender_core::translate(sql, dialect(target)?, &options(session_id, temp_schema))
            .map_err(|e| e.to_string())
    })
}

fn translate_single(
    sql: &str,
    target: &str,
    session_id: Option<String>,
    temp_schema: Option<String>,
) -> CoreResult<String> {
    call(|| {
        sqlrender_core::translate_single_statement(
            sql,
            dialect(target)?,
            &options(session_id, temp_schema),
        )
        .map_err(|e| e.to_string())
    })
}

fn render(sql: &str, names: &[String], values: &[String]) -> CoreResult<String> {
    call(|| sqlrender_core::render(sql, &params(names, values)?).map_err(|e| e.to_string()))
}

/// SqlRender's `check` ignores the values, so each name is paired with an empty one.
fn render_check(sql: &str, names: &[String]) -> CoreResult<Vec<String>> {
    call(|| {
        let pairs: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "")).collect();
        Ok(sqlrender_core::render_check(sql, &pairs))
    })
}

fn split(sql: &str) -> CoreResult<Vec<String>> {
    call(|| Ok(sqlrender_core::split_sql(sql)))
}

fn check(sql: &str, target: &str) -> CoreResult<Vec<String>> {
    call(|| Ok(sqlrender_core::translate_check(sql, dialect(target)?)))
}

fn generate_session_id() -> CoreResult<String> {
    call(|| Ok(sqlrender_core::generate_session_id()))
}

fn global_session_id() -> CoreResult<String> {
    call(|| Ok(sqlrender_core::global_session_id().to_string()))
}

// ---------------------------------------------------------------------------------------------
// JNI glue.
// ---------------------------------------------------------------------------------------------

/// Why a native method failed: the core's (or this crate's) message, or a JNI failure.
#[derive(Debug)]
enum Failure {
    Message(String),
    Jni(jni::errors::Error),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Message(m) => f.write_str(m),
            Failure::Jni(e) => write!(f, "JNI error: {e}"),
        }
    }
}

impl std::error::Error for Failure {}

impl From<jni::errors::Error> for Failure {
    fn from(e: jni::errors::Error) -> Self {
        Failure::Jni(e)
    }
}

impl From<String> for Failure {
    fn from(m: String) -> Self {
        Failure::Message(m)
    }
}

/// Throws `java.lang.RuntimeException` with the failure's text, unformatted (jni's own
/// `ThrowRuntimeExAndDefault` prefixes "Rust error: "), unless an exception is already pending;
/// the native method then returns `null`.
struct ThrowRuntimeException;

impl ThrowRuntimeException {
    fn throw<T: Default>(env: &mut Env<'_>, message: &str) -> jni::errors::Result<T> {
        if !env.exception_check() {
            // `throw_new` reports the exception it raised as `Err(JavaException)`: that is the
            // intended outcome here, so it is not an error of this policy.
            let _ = env.throw_new(
                jni_str!("java/lang/RuntimeException"),
                JNIString::new(message),
            );
        }
        Ok(T::default())
    }
}

impl<T: Default> ErrorPolicy<T, Failure> for ThrowRuntimeException {
    type Captures<'unowned_env_local: 'native_method, 'native_method> = ();

    fn on_error<'unowned_env_local: 'native_method, 'native_method>(
        env: &mut Env<'unowned_env_local>,
        _cap: &mut (),
        err: Failure,
    ) -> jni::errors::Result<T> {
        Self::throw(env, &err.to_string())
    }

    fn on_panic<'unowned_env_local: 'native_method, 'native_method>(
        env: &mut Env<'unowned_env_local>,
        _cap: &mut (),
        payload: Box<dyn std::any::Any + Send + 'static>,
    ) -> jni::errors::Result<T> {
        let msg = payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".to_string());
        // Dropping a payload could itself panic; leak it instead (it is a rare, small object).
        std::mem::forget(payload);
        Self::throw(env, &format!("panic in sqlrender-jni: {msg}"))
    }
}

/// A required string argument; `null` is an error naming the argument.
fn required(env: &Env<'_>, s: &JString<'_>, name: &str) -> Result<String, Failure> {
    if s.is_null() {
        return Err(Failure::Message(format!("{name} must not be null")));
    }
    Ok(s.try_to_string(env)?)
}

/// An optional string argument: `null` is `None`.
fn optional(env: &Env<'_>, s: &JString<'_>) -> Result<Option<String>, Failure> {
    if s.is_null() {
        return Ok(None);
    }
    Ok(Some(s.try_to_string(env)?))
}

/// A `String[]` argument; a `null` array is empty, a `null` element an error.
fn strings(
    env: &mut Env<'_>,
    array: &JObjectArray<'_, JString<'_>>,
    name: &str,
) -> Result<Vec<String>, Failure> {
    if array.is_null() {
        return Ok(Vec::new());
    }
    let len = array.len(env)?;
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let element = array.get_element(env, i)?;
        out.push(required(env, &element, &format!("{name}[{i}]"))?);
        // Free the local reference now: a long array must not fill the local frame.
        env.delete_local_ref(element);
    }
    Ok(out)
}

/// A new `String[]` holding `values`.
fn string_array<'local>(
    env: &mut Env<'local>,
    values: &[String],
) -> Result<JObjectArray<'local, JString<'local>>, Failure> {
    let array = JObjectArray::<JString>::new(env, values.len(), JString::null())?;
    for (i, value) in values.iter().enumerate() {
        let s = JString::from_str(env, value)?;
        array.set_element(env, i, &s)?;
        env.delete_local_ref(s);
    }
    Ok(array)
}

fn new_string<'local>(env: &mut Env<'local>, value: &str) -> Result<JString<'local>, Failure> {
    Ok(JString::from_str(env, value)?)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_ohdsi_sql_Native_translate<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    sql: JString<'caller>,
    target: JString<'caller>,
    session_id: JString<'caller>,
    temp_schema: JString<'caller>,
) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let out = translate(
                &required(env, &sql, "sql")?,
                &required(env, &target, "target")?,
                optional(env, &session_id)?,
                optional(env, &temp_schema)?,
            )?;
            new_string(env, &out)
        })
        .resolve::<ThrowRuntimeException>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_ohdsi_sql_Native_translateSingle<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    sql: JString<'caller>,
    target: JString<'caller>,
    session_id: JString<'caller>,
    temp_schema: JString<'caller>,
) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let out = translate_single(
                &required(env, &sql, "sql")?,
                &required(env, &target, "target")?,
                optional(env, &session_id)?,
                optional(env, &temp_schema)?,
            )?;
            new_string(env, &out)
        })
        .resolve::<ThrowRuntimeException>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_ohdsi_sql_Native_render<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    sql: JString<'caller>,
    names: JObjectArray<'caller, JString<'caller>>,
    values: JObjectArray<'caller, JString<'caller>>,
) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let sql = required(env, &sql, "sql")?;
            let names = strings(env, &names, "names")?;
            let values = strings(env, &values, "values")?;
            let out = render(&sql, &names, &values)?;
            new_string(env, &out)
        })
        .resolve::<ThrowRuntimeException>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_ohdsi_sql_Native_renderCheck<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    sql: JString<'caller>,
    names: JObjectArray<'caller, JString<'caller>>,
    _values: JObjectArray<'caller, JString<'caller>>,
) -> JObjectArray<'caller, JString<'caller>> {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let sql = required(env, &sql, "sql")?;
            let names = strings(env, &names, "names")?;
            let out = render_check(&sql, &names)?;
            string_array(env, &out)
        })
        .resolve::<ThrowRuntimeException>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_ohdsi_sql_Native_split<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    sql: JString<'caller>,
) -> JObjectArray<'caller, JString<'caller>> {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let out = split(&required(env, &sql, "sql")?)?;
            string_array(env, &out)
        })
        .resolve::<ThrowRuntimeException>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_ohdsi_sql_Native_check<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    sql: JString<'caller>,
    target: JString<'caller>,
) -> JObjectArray<'caller, JString<'caller>> {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let out = check(
                &required(env, &sql, "sql")?,
                &required(env, &target, "target")?,
            )?;
            string_array(env, &out)
        })
        .resolve::<ThrowRuntimeException>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_ohdsi_sql_Native_generateSessionId<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let out = generate_session_id()?;
            new_string(env, &out)
        })
        .resolve::<ThrowRuntimeException>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_ohdsi_sql_Native_globalSessionId<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let out = global_session_id()?;
            new_string(env, &out)
        })
        .resolve::<ThrowRuntimeException>()
}

#[cfg(test)]
mod tests;
