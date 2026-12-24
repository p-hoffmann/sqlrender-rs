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
//!     static native String[] sparkInsertTargets(String sql);
//!     static native String   sparkHandleInsert(String sql, String[] tables, String[][] columns);
//!     static native String[] translateBetween(String sql, String from, String to, String mode,
//!             String[] catalogRows, String[] paramTypes, String paramStyle);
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
//! - `sparkInsertTargets` and `sparkHandleInsert` back `BigQuerySparkTranslate.sparkHandleInsert`
//!   (`sqlrender_core::spark_insert_targets` / `spark_handle_insert`): Java looks up the columns
//!   of each target over JDBC and passes them back as parallel arrays; a `null` `columns[i]`
//!   means the lookup of `tables[i]` failed, and `null` arrays are empty.
//!
//! - `translateBetween` is `sqlrender_core::translate_between`: `from` and `to` are engine names
//!   (`Engine::lookup`), `mode` is `compatible`, `preserving` or `exact`. `catalogRows` (a `null`
//!   array is empty) are the target's catalog, `"schema\ttable\tcolumn\ttype"` with an optional
//!   fifth field, the source type; `paramTypes` are the neutral parameter types (`int32`, `text`,
//!   `decimal(10,2)`, ...); `paramStyle` is `question` or `dollar` (`null`: `question`, and in
//!   `exact` the style the target reads). The result is the statements followed by five
//!   elements: `binds=<comma list>`, `columns=<n or empty>`, `terminated=<true|false>`,
//!   `mode=<name>` (the mode that ran) and `admits=<used:ascii:max,…>` (one rule per parameter
//!   type; `sqlrender_core::bindings::translate_between`). `exact` resolves one-part names in the
//!   catalog's only schema and reads each engine's own tables natively, the result named as
//!   written.
//!
//! None of these adds translation behaviour: each converts its arguments and calls
//! `sqlrender_core::bindings`, which the R package uses too. Strings cross the boundary through
//! `GetStringUTFChars`/`NewStringUTF` with jni's modified-UTF-8 conversion, so any well-formed
//! Java string (including supplementary characters) round-trips; a lone surrogate is not valid
//! Unicode and is replaced by U+FFFD.
//!
//! Errors: a core error, a `null` where a value is required and a JNI failure throw
//! `java.lang.RuntimeException` whose message is the error text (for a core error, exactly the
//! core's message); the method then returns `null`. Every core call runs under
//! `sqlrender_core::bindings::guarded_call`, so a panic in the engine becomes such an error and
//! the core has enough stack whatever the Java thread's stack size; `with_env`'s `catch_unwind`
//! is the backstop for any other panic, so no panic unwinds into the JVM.

use jni::errors::ErrorPolicy;
use jni::objects::{JClass, JObjectArray, JString};
use jni::strings::JNIString;
use jni::{jni_str, Env, EnvUnowned};
use sqlrender_core::bindings;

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
            let sql = required(env, &sql, "sql")?;
            let target = required(env, &target, "target")?;
            let session_id = optional(env, &session_id)?;
            let opts = bindings::options(optional(env, &temp_schema)?, session_id);
            let out = bindings::translate(&sql, &target, &opts)?;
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
            let sql = required(env, &sql, "sql")?;
            let target = required(env, &target, "target")?;
            let session_id = optional(env, &session_id)?;
            let opts = bindings::options(optional(env, &temp_schema)?, session_id);
            let out = bindings::translate_single(&sql, &target, &opts)?;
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
            let out = bindings::render(&sql, &names, &values)?;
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
            // SqlRender's `check` does not use the values.
            let out = bindings::render_check(&sql, &names)?;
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
            let out = bindings::split(&required(env, &sql, "sql")?)?;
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
            let out = bindings::translate_check(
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
            let out = bindings::guarded_call(|| Ok(sqlrender_core::generate_session_id()))?;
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
            let out =
                bindings::guarded_call(|| Ok(sqlrender_core::global_session_id().to_string()))?;
            new_string(env, &out)
        })
        .resolve::<ThrowRuntimeException>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_ohdsi_sql_Native_sparkInsertTargets<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    sql: JString<'caller>,
) -> JObjectArray<'caller, JString<'caller>> {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let out = bindings::spark_insert_targets(&required(env, &sql, "sql")?)?;
            string_array(env, &out)
        })
        .resolve::<ThrowRuntimeException>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_ohdsi_sql_Native_sparkHandleInsert<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    sql: JString<'caller>,
    tables: JObjectArray<'caller, JString<'caller>>,
    columns: JObjectArray<'caller, JObjectArray<'caller, JString<'caller>>>,
) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let sql = required(env, &sql, "sql")?;
            let tables = strings(env, &tables, "tables")?;
            let columns = column_lists(env, &columns)?;
            let out = bindings::spark_handle_insert(&sql, &tables, &columns)?;
            new_string(env, &out)
        })
        .resolve::<ThrowRuntimeException>()
}

/// A `String[][]` of column lists: a `null` array is empty, a `null` list `None` (its lookup
/// failed), a `null` name an error.
fn column_lists(
    env: &mut Env<'_>,
    array: &JObjectArray<'_, JObjectArray<'_, JString<'_>>>,
) -> Result<Vec<Option<Vec<String>>>, Failure> {
    if array.is_null() {
        return Ok(Vec::new());
    }
    let len = array.len(env)?;
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let list = array.get_element(env, i)?;
        if list.is_null() {
            out.push(None);
        } else {
            out.push(Some(strings(env, &list, &format!("columns[{i}]"))?));
        }
        env.delete_local_ref(list);
    }
    Ok(out)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_ohdsi_sql_Native_translateBetween<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    sql: JString<'caller>,
    from: JString<'caller>,
    to: JString<'caller>,
    mode: JString<'caller>,
    catalog_rows: JObjectArray<'caller, JString<'caller>>,
    param_types: JObjectArray<'caller, JString<'caller>>,
    param_style: JString<'caller>,
) -> JObjectArray<'caller, JString<'caller>> {
    unowned_env
        .with_env(|env| -> Result<_, Failure> {
            let sql = required(env, &sql, "sql")?;
            let from = required(env, &from, "from")?;
            let to = required(env, &to, "to")?;
            let mode = required(env, &mode, "mode")?;
            let rows = strings(env, &catalog_rows, "catalogRows")?;
            let types = strings(env, &param_types, "paramTypes")?;
            let style = optional(env, &param_style)?;
            let out = bindings::translate_between(
                &sql,
                &from,
                &to,
                &mode,
                &rows,
                &types,
                style.as_deref(),
            )?;
            string_array(env, &out)
        })
        .resolve::<ThrowRuntimeException>()
}
