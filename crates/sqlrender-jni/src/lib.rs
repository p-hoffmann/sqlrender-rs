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
//!   `decimal(10,2)`, ...); `paramStyle` is `question` (default, also `null`) or `dollar`. The
//!   result is the statements followed by three elements: `binds=<comma list>`, `columns=<n or
//!   empty>` and `terminated=<true|false>`. `exact` reads the catalog through the HANA scan view
//!   with positional output names, and resolves one-part names in the catalog's only schema.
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
use sqlrender_core::engine::{
    views, Catalog, Column, Engine, NType, NameScope, Options, OutputNames, Table,
};
use sqlrender_core::{Mode, ParamStyle, ParamType};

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
            let out = bindings::guarded_call(|| {
                translate_between(&sql, &from, &to, &mode, &rows, &types, style.as_deref())
            })?;
            string_array(env, &out)
        })
        .resolve::<ThrowRuntimeException>()
}

/// A value with the name it was first spelled with.
type Named<T> = (String, T);
/// A schema's tables, each with its columns.
type Tables = Vec<Named<Vec<Column>>>;

/// The catalog the rows describe, schemas, tables and columns in the order they first appear.
struct RowCatalog {
    schemas: Vec<Named<Tables>>,
}

fn find<'a, T>(items: &'a mut Vec<Named<T>>, name: &str, new: impl FnOnce() -> T) -> &'a mut T {
    let at = match items.iter().position(|(n, _)| n.eq_ignore_ascii_case(name)) {
        Some(at) => at,
        None => {
            items.push((name.to_string(), new()));
            items.len() - 1
        }
    };
    &mut items[at].1
}

impl RowCatalog {
    /// Parses `schema\ttable\tcolumn\ttype[\tsource_type]` rows; an error names the row's index
    /// only.
    fn parse(rows: &[String]) -> Result<Self, String> {
        let mut schemas: Vec<Named<Tables>> = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            let f: Vec<&str> = row.split('\t').collect();
            if !(4..=5).contains(&f.len()) || f[..4].iter().any(|x| x.is_empty()) {
                return Err(format!(
                    "catalog row {i}: expected schema, table, column, type[, source type] \
                     separated by tabs"
                ));
            }
            let source_type = match f.get(4) {
                Some(t) if !t.is_empty() => {
                    Some(ntype(t).map_err(|e| format!("catalog row {i}: {e}"))?)
                }
                _ => None,
            };
            let tables = find(&mut schemas, f[0], Vec::new);
            // The first spelling met is the table's and the schema's.
            let columns = find(tables, f[1], Vec::new);
            columns.push(Column {
                name: f[2].to_string(),
                target_type: f[3].to_string(),
                source_type,
            });
        }
        Ok(RowCatalog { schemas })
    }
}

impl Catalog for RowCatalog {
    fn schema(&self, name: &str) -> Option<String> {
        self.schemas
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(n, _)| n.clone())
    }

    fn table(&self, schema: &str, name: &str) -> Option<Table> {
        let (_, tables) = self.schemas.iter().find(|(n, _)| n == schema)?;
        let (name, columns) = tables.iter().find(|(n, _)| n.eq_ignore_ascii_case(name))?;
        Some(Table {
            name: name.clone(),
            columns: columns.clone(),
        })
    }
}

/// A neutral type name: `bool`, `int8` ... `int128`, `uint8` ... `uint128`, `decimal[(p,s)]`,
/// `float32`, `float64`, `text[(n)]`, `char(n)`, `date`, `time`, `timestamp[(digits)]`; any other
/// name is an opaque type.
fn ntype(name: &str) -> Result<NType, String> {
    let lower = name.trim().to_ascii_lowercase();
    let (base, args) = match lower.split_once('(') {
        Some((base, rest)) => {
            let rest = rest
                .strip_suffix(')')
                .ok_or_else(|| format!("invalid type '{name}'"))?;
            let args = rest
                .split(',')
                .map(|a| a.trim().parse::<u32>())
                .collect::<Result<Vec<u32>, _>>()
                .map_err(|_| format!("invalid type '{name}'"))?;
            (base.trim_end().to_string(), args)
        }
        None => (lower.clone(), Vec::new()),
    };
    let small = |v: u32| u8::try_from(v).map_err(|_| format!("invalid type '{name}'"));
    let int = |bits, signed| NType::Int { bits, signed };
    Ok(match (base.as_str(), args.as_slice()) {
        ("bool" | "boolean", []) => NType::Bool,
        ("int8", []) => int(8, true),
        ("int16", []) => int(16, true),
        ("int32", []) => int(32, true),
        ("int64", []) => int(64, true),
        ("int128", []) => int(128, true),
        ("uint8", []) => int(8, false),
        ("uint16", []) => int(16, false),
        ("uint32", []) => int(32, false),
        ("uint64", []) => int(64, false),
        ("uint128", []) => int(128, false),
        ("decimal", []) => NType::Decimal {
            precision: None,
            scale: None,
        },
        ("decimal", [p]) => NType::Decimal {
            precision: Some(small(*p)?),
            scale: Some(0),
        },
        ("decimal", [p, s]) => NType::Decimal {
            precision: Some(small(*p)?),
            scale: Some(small(*s)?),
        },
        ("float32", []) => NType::Float { bits: 32 },
        ("float64", []) => NType::Float { bits: 64 },
        ("text", []) => NType::Text {
            max_units: None,
            fixed: false,
        },
        ("text", [n]) => NType::Text {
            max_units: Some(*n),
            fixed: false,
        },
        ("char", [n]) => NType::Text {
            max_units: Some(*n),
            fixed: true,
        },
        ("date", []) => NType::Date,
        ("time", []) => NType::Time,
        ("timestamp", []) => NType::Timestamp { frac_digits: 6 },
        ("timestamp", [d]) => NType::Timestamp {
            frac_digits: small(*d)?,
        },
        _ => NType::Opaque(name.trim().to_ascii_uppercase()),
    })
}

/// SqlRender's type of a HANA `?` parameter, for Preserving HANA input.
fn param_type(t: &NType) -> ParamType {
    match t {
        NType::Int { .. } | NType::Decimal { .. } | NType::Float { .. } => ParamType::Number,
        NType::Date => ParamType::Date,
        NType::Timestamp { .. } => ParamType::Timestamp,
        NType::Opaque(n) if matches!(n.as_str(), "BINARY" | "BLOB" | "BYTEA") => ParamType::Binary,
        _ => ParamType::Text,
    }
}

fn parse_mode(mode: &str) -> Result<Mode, String> {
    match mode.trim().to_ascii_lowercase().as_str() {
        "compatible" => Ok(Mode::Compatible),
        "preserving" => Ok(Mode::Preserving),
        "exact" => Ok(Mode::Exact),
        _ => Err(format!(
            "unknown mode '{mode}'; valid modes: compatible, preserving, exact"
        )),
    }
}

fn parse_style(style: Option<&str>) -> Result<ParamStyle, String> {
    match style.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") | Some("question") => Ok(ParamStyle::Question),
        Some("dollar") => Ok(ParamStyle::Dollar),
        Some(_) => Err("unknown parameter style; valid styles: question, dollar".to_string()),
    }
}

/// `sqlrender_core::translate_between` over the binding's string arguments: the statements, then
/// `binds=`, `columns=` and `terminated=`. Errors are the core's (or the argument's) text, never
/// a parameter value.
fn translate_between(
    sql: &str,
    from: &str,
    to: &str,
    mode: &str,
    catalog_rows: &[String],
    param_types: &[String],
    param_style: Option<&str>,
) -> bindings::Result<Vec<String>> {
    let from = Engine::lookup(from).map_err(|e| e.to_string())?;
    let to = Engine::lookup(to).map_err(|e| e.to_string())?;
    let mode = parse_mode(mode)?;
    let style = parse_style(param_style)?;
    let types = param_types
        .iter()
        .map(|t| ntype(t))
        .collect::<Result<Vec<_>, _>>()?;
    let catalog = RowCatalog::parse(catalog_rows)?;
    let scope: &dyn Catalog = &catalog;
    let mut opts = Options {
        mode,
        catalog: (!catalog_rows.is_empty()).then_some(scope),
        param_style: style,
        ..Options::default()
    };
    opts.sqlrender = opts
        .sqlrender
        .clone()
        .with_param_style(style)
        .with_param_types(types.iter().map(param_type));
    opts.params = types;
    if mode == Mode::Exact {
        // The proven translation reads the target through the HANA scan view and writes the
        // result's columns by position.
        opts.view = &views::TREX_HANA_SCAN;
        opts.output = OutputNames::Positional;
        let only = match catalog.schemas.as_slice() {
            [(name, _)] => Some(name.clone()),
            _ => None,
        };
        opts.names = NameScope {
            catalog_alias: None,
            default_schema: only,
        };
    }
    let out = sqlrender_core::translate_between(sql, from, to, &opts).map_err(|e| e.to_string())?;
    let binds: Vec<String> = out.binds.iter().map(|b| b.to_string()).collect();
    let mut result = out.statements.clone();
    result.push(format!("binds={}", binds.join(",")));
    result.push(format!(
        "columns={}",
        out.columns.map(|c| c.to_string()).unwrap_or_default()
    ));
    result.push(format!("terminated={}", out.terminated));
    Ok(result)
}
