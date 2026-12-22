//! WebAssembly binding of `sqlrender-core`: `translate(sql, target, options?)`,
//! `translateFrom(sql, source, target, options?)` and
//! `translateBetween(sql, from, to, options?)` for JavaScript.
//!
//! Errors are plain objects `{ kind, message, construct? }` (the JS wrapper in `js/index.js`
//! turns them into `SqlRenderError`). The conversions are in ordinary Rust functions so they
//! are unit tested natively; only the exports need a JS host.

use sqlrender_core::engine::{
    views, Catalog, Column, Fallback, NType, NameScope, OutputNames, Table,
};
use sqlrender_core::{
    Engine, Mode, Options as CoreOptions, ParamStyle, ParamType, TranslateError, TranslateOptions,
    Translated,
};
use std::collections::BTreeMap;
use wasm_bindgen::prelude::*;

/// The deepest nesting of parentheses plus `CASE` blocks translated. WebAssembly cannot switch
/// stacks as the native build does (`sqlrender-core`'s `stack.rs`), and the runtime runs the
/// module on the host's call stack (about 1 MB in V8): in release builds that stack overflowed
/// at about 395 nested `CASE` and 413 nested parentheses in Deno, whatever the module's own
/// stack size. Deeper statements are refused up front with kind `TooDeep`; this limit leaves
/// about half the measured depth as margin for hosts with less stack.
pub const MAX_NESTING: usize = 200;

/// A failure as the JS wrapper reports it.
#[derive(Debug, PartialEq, Eq)]
pub struct Failure {
    pub kind: &'static str,
    pub message: String,
    pub construct: Option<String>,
}

impl Failure {
    fn new(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            construct: None,
        }
    }

    fn into_js(self) -> JsValue {
        let obj = js_sys::Object::new();
        let set = |k: &str, v: JsValue| {
            let _ = js_sys::Reflect::set(&obj, &JsValue::from_str(k), &v);
        };
        set("kind", JsValue::from_str(self.kind));
        set("message", JsValue::from_str(&self.message));
        if let Some(c) = &self.construct {
            set("construct", JsValue::from_str(c));
        }
        obj.into()
    }
}

impl From<TranslateError> for Failure {
    fn from(e: TranslateError) -> Self {
        let kind = match &e {
            TranslateError::UnknownDialect(_) => "UnknownDialect",
            TranslateError::UnsupportedDialect(_) => "UnsupportedDialect",
            TranslateError::InvalidSessionId(_) => "InvalidSessionId",
            TranslateError::MultipleStatements(_) => "MultipleStatements",
            TranslateError::Parse { .. } => "Parse",
            TranslateError::Engine(_) => "Engine",
            TranslateError::Unsupported { .. } => "Unsupported",
            _ => "Other",
        };
        let mut failure = Failure::new(kind, e.to_string());
        if let TranslateError::Unsupported { construct, .. } = e {
            failure.construct = Some(construct);
        }
        failure
    }
}

/// The options a JS caller passes, before they become [`TranslateOptions`]. A new core option is
/// one field here, one line in `from_js` and one line in `to_core`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub temp_emulation_schema: Option<String>,
    pub session_id: Option<String>,
    pub schema_placeholders: BTreeMap<String, String>,
    pub param_style: ParamStyle,
    pub param_types: Vec<ParamType>,
}

impl Options {
    fn from_js(value: &JsValue) -> Result<Self, Failure> {
        Self::from_js_with(value, &[])
    }

    /// [`Options::from_js`] where the names `extra` are allowed too (the caller reads them).
    fn from_js_with(value: &JsValue, extra: &[&str]) -> Result<Self, Failure> {
        if value.is_undefined() || value.is_null() {
            return Ok(Self::default());
        }
        if !value.is_object() {
            return Err(Failure::new("InvalidOption", "options must be an object"));
        }
        // A mistyped or unsupported name (`paramstyle`, `upsertKeys`) would be ignored silently.
        for key in js_sys::Object::keys(&js_sys::Object::from(value.clone())).iter() {
            let key = key.as_string().unwrap_or_default();
            if !OPTION_NAMES.contains(&key.as_str()) && !extra.contains(&key.as_str()) {
                let names: Vec<&str> = OPTION_NAMES.iter().chain(extra).copied().collect();
                return Err(invalid(format!(
                    "unknown option {key} (options are {})",
                    names.join(", ")
                )));
            }
        }
        Ok(Self {
            temp_emulation_schema: string_field(value, "tempEmulationSchema")?,
            session_id: string_field(value, "sessionId")?,
            schema_placeholders: placeholders_field(value)?,
            param_style: param_style_field(value)?,
            param_types: param_types_field(value)?,
        })
    }

    fn to_core(&self, session_id: impl FnOnce() -> String) -> TranslateOptions {
        let mut opts = TranslateOptions::new();
        if let Some(schema) = &self.temp_emulation_schema {
            opts = opts.with_temp_emulation_schema(schema.clone());
        }
        for (name, value) in &self.schema_placeholders {
            opts = opts.with_schema_placeholder(name.clone(), value.clone());
        }
        opts.with_param_style(self.param_style)
            .with_param_types(self.param_types.iter().copied())
            .with_session_id(self.session_id.clone().unwrap_or_else(session_id))
    }
}

/// The option names [`Options::from_js`] reads.
const OPTION_NAMES: [&str; 5] = [
    "tempEmulationSchema",
    "sessionId",
    "schemaPlaceholders",
    "paramStyle",
    "paramTypes",
];

fn invalid(msg: impl Into<String>) -> Failure {
    Failure::new("InvalidOption", msg)
}

fn field(obj: &JsValue, name: &str) -> Result<Option<JsValue>, Failure> {
    let v = js_sys::Reflect::get(obj, &JsValue::from_str(name))
        .map_err(|_| invalid(format!("cannot read option {name}")))?;
    Ok(if v.is_undefined() || v.is_null() {
        None
    } else {
        Some(v)
    })
}

fn placeholders_field(obj: &JsValue) -> Result<BTreeMap<String, String>, Failure> {
    let Some(v) = field(obj, "schemaPlaceholders")? else {
        return Ok(BTreeMap::new());
    };
    let bad = || invalid("option schemaPlaceholders must be an object of strings");
    // Object.entries of a Map is empty, so its entries would be dropped.
    if !v.is_object() || js_sys::Array::is_array(&v) || v.is_instance_of::<js_sys::Map>() {
        return Err(bad());
    }
    let mut map = BTreeMap::new();
    for entry in js_sys::Object::entries(&js_sys::Object::from(v)).iter() {
        let pair = js_sys::Array::from(&entry);
        match (pair.get(0).as_string(), pair.get(1).as_string()) {
            (Some(k), Some(val)) => {
                map.insert(k, val);
            }
            _ => return Err(bad()),
        }
    }
    Ok(map)
}

fn param_style_field(obj: &JsValue) -> Result<ParamStyle, Failure> {
    match string_field(obj, "paramStyle")?.as_deref() {
        None | Some("question") => Ok(ParamStyle::Question),
        Some("dollar") => Ok(ParamStyle::Dollar),
        Some(other) => Err(invalid(format!(
            "option paramStyle must be \"question\" or \"dollar\", not \"{other}\""
        ))),
    }
}

fn param_types_field(obj: &JsValue) -> Result<Vec<ParamType>, Failure> {
    let Some(v) = field(obj, "paramTypes")? else {
        return Ok(Vec::new());
    };
    if !js_sys::Array::is_array(&v) {
        return Err(invalid("option paramTypes must be an array"));
    }
    js_sys::Array::from(&v)
        .iter()
        .map(|t| match t.as_string().as_deref() {
            Some("text") => Ok(ParamType::Text),
            Some("number") => Ok(ParamType::Number),
            Some("date") => Ok(ParamType::Date),
            Some("timestamp") => Ok(ParamType::Timestamp),
            Some("binary") => Ok(ParamType::Binary),
            _ => Err(invalid(
                "option paramTypes must contain \"text\", \"number\", \"date\", \"timestamp\" or \"binary\"",
            )),
        })
        .collect()
}

fn string_field(obj: &JsValue, name: &str) -> Result<Option<String>, Failure> {
    let v = js_sys::Reflect::get(obj, &JsValue::from_str(name))
        .map_err(|_| Failure::new("InvalidOption", format!("cannot read option {name}")))?;
    if v.is_undefined() || v.is_null() {
        return Ok(None);
    }
    v.as_string()
        .map(Some)
        .ok_or_else(|| Failure::new("InvalidOption", format!("option {name} must be a string")))
}

/// What one parenthesis or `CASE` level costs in [`nesting_depth`]. A sub-query level
/// (`( SELECT` / `( WITH`) recurses through several parser, transform and generator frames, and
/// translation time grows steeply with sub-query depth (25 nested levels took about 10 s per
/// target in CI), so it counts as `SUBQUERY_WEIGHT` levels: 8 nested sub-queries at most.
const SUBQUERY_WEIGHT: usize = 25;

/// The most `UNION` / `INTERSECT` / `EXCEPT` / `MINUS` operators in one statement. Chains are
/// left-deep, so their recursion depth grows with the length although no parenthesis does.
pub const MAX_SET_OPERATORS: usize = 100;

/// The shape of a statement that decides whether it fits the host's call stack.
#[derive(Debug, PartialEq, Eq)]
pub struct Shape {
    /// The deepest nesting of parentheses plus `CASE` blocks at any point; a sub-query counts
    /// `SUBQUERY_WEIGHT`.
    pub depth: usize,
    /// Set operators in the statement.
    pub set_operators: usize,
}

/// The [`Shape`] of `sql`. Strings, quoted identifiers and comments are skipped.
pub fn shape(sql: &str) -> Shape {
    let b = sql.as_bytes();
    let (mut i, mut depth, mut max) = (0, 0usize, 0usize);
    let mut set_operators = 0usize;
    // The weight of each open parenthesis and `CASE`, innermost last.
    let mut open: Vec<(bool, usize)> = Vec::new();
    while i < b.len() {
        match b[i] {
            b'\'' | b'"' | b'`' => {
                let q = b[i];
                i += 1;
                while i < b.len() {
                    if b[i] == q {
                        if b.get(i + 1) == Some(&q) {
                            i += 1;
                        } else {
                            break;
                        }
                    }
                    i += 1;
                }
            }
            b'[' => {
                while i < b.len() && b[i] != b']' {
                    i += 1;
                }
            }
            b'-' if b.get(i + 1) == Some(&b'-') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i += 1;
            }
            b'(' => {
                let mut j = i + 1;
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                let k = (j..b.len())
                    .find(|&k| !b[k].is_ascii_alphabetic())
                    .unwrap_or(b.len());
                let word = &sql[j..k];
                let w = if word.eq_ignore_ascii_case("select") || word.eq_ignore_ascii_case("with")
                {
                    SUBQUERY_WEIGHT
                } else {
                    1
                };
                open.push((false, w));
                depth += w;
                max = max.max(depth);
            }
            b')' => {
                // A `)` closes the innermost parenthesis, not a `CASE`.
                if let Some(pos) = open.iter().rposition(|(is_case, _)| !is_case) {
                    depth -= open.remove(pos).1;
                }
            }
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let start = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                let word = &sql[start..i];
                if word.eq_ignore_ascii_case("case") {
                    open.push((true, 1));
                    depth += 1;
                    max = max.max(depth);
                } else if word.eq_ignore_ascii_case("end") {
                    if let Some(pos) = open.iter().rposition(|(is_case, _)| *is_case) {
                        depth -= open.remove(pos).1;
                    }
                } else if ["union", "intersect", "except", "minus"]
                    .iter()
                    .any(|w| word.eq_ignore_ascii_case(w))
                {
                    set_operators += 1;
                }
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    Shape {
        depth: max,
        set_operators,
    }
}

/// The deepest nesting of `sql` (see [`Shape::depth`]).
pub fn nesting_depth(sql: &str) -> usize {
    shape(sql).depth
}

fn check_depth(sql: &str) -> Result<(), Failure> {
    let shape = shape(sql);
    if shape.depth > MAX_NESTING {
        return Err(Failure::new(
            "TooDeep",
            format!(
                "statement is nested {} levels deep (a sub-query counts {SUBQUERY_WEIGHT}); at most {MAX_NESTING} are supported",
                shape.depth
            ),
        ));
    }
    if shape.set_operators > MAX_SET_OPERATORS {
        return Err(Failure::new(
            "TooDeep",
            format!(
                "statement has {} UNION/INTERSECT/EXCEPT operators; at most {MAX_SET_OPERATORS} are supported",
                shape.set_operators
            ),
        ));
    }
    Ok(())
}

fn translate_impl(
    sql: &str,
    source: &str,
    target: &str,
    options: &JsValue,
    session_id: impl FnOnce() -> String,
    check: bool,
) -> Result<String, Failure> {
    let opts = Options::from_js(options)?.to_core(session_id);
    if check {
        check_depth(sql)?;
    }
    Ok(sqlrender_core::translate_from(sql, source, target, &opts)?)
}

/// The option names [`translate_between_raw`] reads besides [`OPTION_NAMES`].
const BETWEEN_OPTION_NAMES: [&str; 7] = [
    "mode",
    "catalog",
    "params",
    "output",
    "fallback",
    "catalogAlias",
    "defaultSchema",
];

/// The neutral type named `s`: `bool`, `int8` .. `int128`, `uint8` .. `uint128`, `decimal`,
/// `decimal(p)`, `decimal(p,s)`, `float32`, `float64`, `text`, `text(n)`, `char(n)`, `date`,
/// `time`, `timestamp`, `timestamp(n)`, `opaque(NAME)`.
pub fn parse_ntype(s: &str) -> Option<NType> {
    let t = s.trim();
    let (name, args) = match t.split_once('(') {
        Some((n, rest)) => (n.trim(), Some(rest.strip_suffix(')')?)),
        None => (t, None),
    };
    let lower = name.to_ascii_lowercase();
    let nums: Vec<u32> = match args {
        Some(a) if lower != "opaque" => a
            .split(',')
            .map(|n| n.trim().parse::<u32>().ok())
            .collect::<Option<_>>()?,
        _ => Vec::new(),
    };
    let byte = |n: u32| u8::try_from(n).ok();
    Some(match (lower.as_str(), args) {
        ("bool", None) => NType::Bool,
        ("date", None) => NType::Date,
        ("time", None) => NType::Time,
        ("float32", None) => NType::Float { bits: 32 },
        ("float64", None) => NType::Float { bits: 64 },
        ("opaque", Some(a)) if !a.trim().is_empty() => NType::Opaque(a.trim().to_string()),
        ("timestamp", _) => match nums[..] {
            [] => NType::Timestamp { frac_digits: 6 },
            [n] => NType::Timestamp {
                frac_digits: byte(n)?,
            },
            _ => return None,
        },
        ("decimal", _) => match nums[..] {
            [] => NType::Decimal {
                precision: None,
                scale: None,
            },
            [p] => NType::Decimal {
                precision: Some(byte(p)?),
                scale: Some(0),
            },
            [p, sc] => NType::Decimal {
                precision: Some(byte(p)?),
                scale: Some(byte(sc)?),
            },
            _ => return None,
        },
        ("text", _) => match nums[..] {
            [] => NType::Text {
                max_units: None,
                fixed: false,
            },
            [n] => NType::Text {
                max_units: Some(n),
                fixed: false,
            },
            _ => return None,
        },
        ("char", Some(_)) => match nums[..] {
            [n] => NType::Text {
                max_units: Some(n),
                fixed: true,
            },
            _ => return None,
        },
        (n, None) => {
            let (signed, bits) = match n.strip_prefix("uint") {
                Some(b) => (false, b),
                None => (true, n.strip_prefix("int")?),
            };
            match bits.parse::<u8>().ok()? {
                bits @ (8 | 16 | 32 | 64 | 128) => NType::Int { bits, signed },
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// The name of `t`, as [`parse_ntype`] reads it.
pub fn ntype_name(t: &NType) -> String {
    match t {
        NType::Bool => "bool".into(),
        NType::Int { bits, signed } => format!("{}int{bits}", if *signed { "" } else { "u" }),
        NType::Decimal {
            precision: Some(p),
            scale: Some(s),
        } => format!("decimal({p},{s})"),
        NType::Decimal { .. } => "decimal".into(),
        NType::Float { bits } => format!("float{bits}"),
        NType::Text {
            max_units: Some(n),
            fixed: true,
        } => format!("char({n})"),
        NType::Text {
            max_units: Some(n), ..
        } => format!("text({n})"),
        NType::Text { .. } => "text".into(),
        NType::Date => "date".into(),
        NType::Time => "time".into(),
        NType::Timestamp { frac_digits } => format!("timestamp({frac_digits})"),
        NType::Opaque(name) => format!("opaque({name})"),
    }
}

fn ntype_value(v: &JsValue, what: &str) -> Result<NType, Failure> {
    v.as_string()
        .and_then(|s| parse_ntype(&s))
        .ok_or_else(|| invalid(format!("{what} must be a neutral type name such as \"int32\", \"decimal(10,2)\" or \"text(30)\"")))
}

/// The target's catalog an `Exact` translation reads: the `catalog` option's rows. A name
/// matches exactly first, then ignoring case when that finds one spelling.
pub struct RowsCatalog {
    /// `(schema, table, column, target type, source type)`, in order.
    pub rows: Vec<(String, String, String, String, Option<NType>)>,
}

impl RowsCatalog {
    fn pick<'a>(names: impl Iterator<Item = &'a str>, wanted: &str) -> Option<&'a str> {
        let names: Vec<&str> = names.collect();
        names.iter().copied().find(|n| *n == wanted).or_else(|| {
            let mut hits = names
                .iter()
                .copied()
                .filter(|n| n.eq_ignore_ascii_case(wanted));
            let first = hits.next()?;
            hits.all(|h| h == first).then_some(first)
        })
    }
}

impl Catalog for RowsCatalog {
    fn schema(&self, name: &str) -> Option<String> {
        Self::pick(self.rows.iter().map(|r| r.0.as_str()), name).map(str::to_string)
    }

    fn table(&self, schema: &str, name: &str) -> Option<Table> {
        let in_schema = || self.rows.iter().filter(|r| r.0 == schema);
        let table = Self::pick(in_schema().map(|r| r.1.as_str()), name)?;
        Some(Table {
            name: table.to_string(),
            columns: in_schema()
                .filter(|r| r.1 == table)
                .map(|r| Column {
                    name: r.2.clone(),
                    target_type: r.3.clone(),
                    source_type: r.4.clone(),
                })
                .collect(),
        })
    }
}

fn catalog_field(obj: &JsValue) -> Result<Option<RowsCatalog>, Failure> {
    let Some(v) = field(obj, "catalog")? else {
        return Ok(None);
    };
    if !js_sys::Array::is_array(&v) {
        return Err(invalid(
            "option catalog must be an array of { schema, table, column, type, sourceType? }",
        ));
    }
    let mut rows = Vec::new();
    for (i, row) in js_sys::Array::from(&v).iter().enumerate() {
        if !row.is_object() {
            return Err(invalid(format!("catalog[{i}] must be an object")));
        }
        let text = |name: &str| -> Result<String, Failure> {
            field(&row, name)?
                .and_then(|x| x.as_string())
                .filter(|x| !x.is_empty())
                .ok_or_else(|| invalid(format!("catalog[{i}].{name} must be a non-empty string")))
        };
        let source = match field(&row, "sourceType")? {
            None => None,
            Some(t) => Some(ntype_value(&t, &format!("catalog[{i}].sourceType"))?),
        };
        rows.push((
            text("schema")?,
            text("table")?,
            text("column")?,
            text("type")?,
            source,
        ));
    }
    Ok(Some(RowsCatalog { rows }))
}

fn mode_field(obj: &JsValue) -> Result<Mode, Failure> {
    match string_field(obj, "mode")?.as_deref() {
        None | Some("compatible") => Ok(Mode::Compatible),
        Some("preserving") => Ok(Mode::Preserving),
        Some("exact") => Ok(Mode::Exact),
        Some(other) => Err(invalid(format!(
            "option mode must be \"compatible\", \"preserving\" or \"exact\", not \"{other}\""
        ))),
    }
}

fn between_impl(
    sql: &str,
    from: &str,
    to: &str,
    options: &JsValue,
    session_id: impl FnOnce() -> String,
) -> Result<Translated, Failure> {
    let nullish = options.is_undefined() || options.is_null();
    let base = Options::from_js_with(options, &BETWEEN_OPTION_NAMES)?;
    let obj: JsValue = if nullish {
        js_sys::Object::new().into()
    } else {
        options.clone()
    };
    let mode = mode_field(&obj)?;
    let catalog = catalog_field(&obj)?;
    let params = match field(&obj, "params")? {
        None => Vec::new(),
        Some(v) if js_sys::Array::is_array(&v) => js_sys::Array::from(&v)
            .iter()
            .map(|t| ntype_value(&t, "option params entries"))
            .collect::<Result<_, _>>()?,
        Some(_) => return Err(invalid("option params must be an array")),
    };
    let output = match string_field(&obj, "output")?.as_deref() {
        None => None,
        Some("positional") => Some(OutputNames::Positional),
        Some("asWritten") => Some(OutputNames::AsWritten),
        Some(other) => {
            return Err(invalid(format!(
                "option output must be \"positional\" or \"asWritten\", not \"{other}\""
            )))
        }
    };
    let fallback = match string_field(&obj, "fallback")?.as_deref() {
        None | Some("decline") => Fallback::Decline,
        Some("preserving") => Fallback::Preserving,
        Some(other) => {
            return Err(invalid(format!(
                "option fallback must be \"decline\" or \"preserving\", not \"{other}\""
            )))
        }
    };
    let from = Engine::lookup(from)?;
    let to = Engine::lookup(to)?;
    check_depth(sql)?;
    let mut opts = CoreOptions::compatible(base.to_core(session_id));
    opts.mode = mode;
    opts.params = params;
    opts.fallback = fallback;
    opts.names = NameScope {
        catalog_alias: string_field(&obj, "catalogAlias")?,
        default_schema: string_field(&obj, "defaultSchema")?,
    };
    opts.catalog = catalog.as_ref().map(|c| c as &dyn Catalog);
    if mode == Mode::Exact && to == Engine::Hana {
        // The proven DuckDB to HANA translation reads HANA through trex's scan and names the
        // result columns c1..cN.
        opts.view = &views::TREX_HANA_SCAN;
        opts.output = OutputNames::Positional;
    }
    if let Some(output) = output {
        opts.output = output;
    }
    Ok(sqlrender_core::translate_between(sql, from, to, &opts)?)
}

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Compatible => "compatible",
        Mode::Preserving => "preserving",
        Mode::Exact => "exact",
    }
}

/// The result object: `{ statements, terminated, binds, columns, mode, admits }`.
fn translated_to_js(t: &Translated) -> JsValue {
    let obj = js_sys::Object::new();
    let set = |o: &js_sys::Object, k: &str, v: JsValue| {
        let _ = js_sys::Reflect::set(o, &JsValue::from_str(k), &v);
    };
    let statements = js_sys::Array::new();
    for s in &t.statements {
        statements.push(&JsValue::from_str(s));
    }
    let binds = js_sys::Array::new();
    for b in &t.binds {
        binds.push(&JsValue::from_f64(*b as f64));
    }
    let admits = js_sys::Array::new();
    for rule in &t.admits.rules {
        let r = js_sys::Object::new();
        set(&r, "type", JsValue::from_str(&ntype_name(&rule.ty)));
        set(&r, "used", JsValue::from_bool(rule.used));
        set(&r, "ascii", JsValue::from_bool(rule.ascii));
        set(
            &r,
            "maxTextUnits",
            rule.max_text_units
                .map_or(JsValue::NULL, |n| JsValue::from_f64(f64::from(n))),
        );
        admits.push(&r);
    }
    set(&obj, "statements", statements.into());
    set(&obj, "terminated", JsValue::from_bool(t.terminated));
    set(&obj, "binds", binds.into());
    set(
        &obj,
        "columns",
        t.columns
            .map_or(JsValue::NULL, |n| JsValue::from_f64(n as f64)),
    );
    set(&obj, "mode", JsValue::from_str(mode_name(t.mode)));
    set(&obj, "admits", admits.into());
    obj.into()
}

/// A random session id for a call that gives none: the core's source of randomness needs the
/// clock, which WebAssembly has no access to.
fn random_session_id() -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let pick = |n: usize| CHARS[(js_sys::Math::random() * n as f64) as usize % n] as char;
    let mut id = String::with_capacity(8);
    id.push(pick(26));
    for _ in 1..8 {
        id.push(pick(CHARS.len()));
    }
    id
}

fn translate_with(
    sql: &str,
    source: &str,
    target: &str,
    options: &JsValue,
    check: bool,
) -> Result<String, JsValue> {
    thread_local! {
        static SESSION: String = random_session_id();
    }
    translate_impl(
        sql,
        source,
        target,
        options,
        || SESSION.with(Clone::clone),
        check,
    )
    .map_err(Failure::into_js)
}

/// Translates OHDSI SQL into `target`; throws `{ kind, message, construct? }`.
#[wasm_bindgen(js_name = translateRaw)]
pub fn translate_raw(sql: &str, target: &str, options: JsValue) -> Result<String, JsValue> {
    translate_with(sql, "sql server", target, &options, true)
}

/// Translates `sql` written in `source` (`"sql server"`, `"hana"` or `"duckdb"`) into `target`.
/// `"duckdb"` input throws `Unsupported` for every known target: it translates to HANA only,
/// through the Rust API's `translate_duckdb_to_hana`, which needs a HANA catalog.
#[wasm_bindgen(js_name = translateFromRaw)]
pub fn translate_from_raw(
    sql: &str,
    source: &str,
    target: &str,
    options: JsValue,
) -> Result<String, JsValue> {
    translate_with(sql, source, target, &options, true)
}

/// Translates `sql` from engine `from` into engine `to` (`options.mode`: `"compatible"` by
/// default, `"preserving"` or `"exact"`); throws `{ kind, message, construct? }`. Returns
/// `{ statements, terminated, binds, columns, mode, admits }`; no parameter value is ever read
/// or returned.
#[wasm_bindgen(js_name = translateBetweenRaw)]
pub fn translate_between_raw(
    sql: &str,
    from: &str,
    to: &str,
    options: JsValue,
) -> Result<JsValue, JsValue> {
    thread_local! {
        static SESSION: String = random_session_id();
    }
    between_impl(sql, from, to, &options, || SESSION.with(Clone::clone))
        .map(|t| translated_to_js(&t))
        .map_err(Failure::into_js)
}

/// [`translate_raw`] without the nesting check, so a test can force a host stack overflow.
/// Not part of the API.
#[doc(hidden)]
#[wasm_bindgen(js_name = translateUncheckedForTests)]
pub fn translate_unchecked_for_tests(
    sql: &str,
    target: &str,
    options: JsValue,
) -> Result<String, JsValue> {
    translate_with(sql, "sql server", target, &options, false)
}

/// Panics, which traps the module (`panic = abort`), so a test can check how the wrapper
/// handles a trap. Not part of the API.
#[doc(hidden)]
#[wasm_bindgen(js_name = panicForTests)]
pub fn panic_for_tests() {
    panic!("panicForTests");
}

/// The supported target dialect names.
#[wasm_bindgen(js_name = supportedDialects)]
pub fn supported_dialects() -> Vec<String> {
    sqlrender_core::supported_dialects()
        .iter()
        .map(|d| d.name().to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_counts_parens_and_case() {
        assert_eq!(nesting_depth("SELECT 1"), 0);
        assert_eq!(nesting_depth("SELECT ((1))"), 2);
        assert_eq!(
            nesting_depth("SELECT CASE WHEN a THEN CASE WHEN b THEN (1) END END"),
            3
        );
    }

    #[test]
    fn depth_skips_strings_identifiers_and_comments() {
        assert_eq!(
            nesting_depth("SELECT '(((' , \"(((\", [(((] -- (((\n/* ((( */"),
            0
        );
        assert_eq!(nesting_depth("SELECT 'it''s (((' FROM t"), 0);
    }

    #[test]
    fn a_subquery_counts_more_than_a_parenthesis() {
        assert_eq!(nesting_depth("SELECT * FROM (SELECT 1) t"), SUBQUERY_WEIGHT);
        assert_eq!(
            nesting_depth("SELECT * FROM ( select * FROM (WITH c AS (SELECT 1) SELECT 1) t) u"),
            3 * SUBQUERY_WEIGHT
        );
        assert_eq!(nesting_depth("SELECT f((1), (2))"), 2);
    }

    #[test]
    fn set_operators_are_counted_and_limited() {
        let sql = |n: usize| vec!["SELECT 1"; n + 1].join(" UNION ALL ");
        assert_eq!(shape(&sql(3)).set_operators, 3);
        assert!(check_depth(&sql(MAX_SET_OPERATORS)).is_ok());
        assert_eq!(
            check_depth(&sql(MAX_SET_OPERATORS + 1)).unwrap_err().kind,
            "TooDeep"
        );
        assert_eq!(
            shape("SELECT 'a union b' AS \"except\" -- minus").set_operators,
            0
        );
    }

    #[test]
    fn too_deep_is_refused() {
        let sql = format!(
            "SELECT {}1{}",
            "(".repeat(MAX_NESTING + 1),
            ")".repeat(MAX_NESTING + 1)
        );
        let err = check_depth(&sql).unwrap_err();
        assert_eq!(err.kind, "TooDeep");
        assert!(check_depth(&format!(
            "SELECT {}1{}",
            "(".repeat(MAX_NESTING),
            ")".repeat(MAX_NESTING)
        ))
        .is_ok());
    }

    #[test]
    fn neutral_type_names_round_trip() {
        for name in [
            "bool",
            "int8",
            "int32",
            "uint16",
            "int128",
            "decimal",
            "decimal(10,2)",
            "float32",
            "float64",
            "text",
            "text(30)",
            "char(8)",
            "date",
            "time",
            "timestamp(6)",
            "opaque(OTHER)",
        ] {
            let t = parse_ntype(name).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(ntype_name(&t), name);
        }
        assert_eq!(parse_ntype("INT32"), parse_ntype("int32"));
        for bad in [
            "",
            "int7",
            "integer",
            "decimal(1,2,3)",
            "char",
            "text(x)",
            "opaque()",
        ] {
            assert_eq!(parse_ntype(bad), None, "{bad}");
        }
    }

    #[test]
    fn catalog_matches_names_exactly_then_ignoring_case() {
        let row =
            |s: &str, t: &str, c: &str| (s.into(), t.into(), c.into(), "INTEGER".into(), None);
        let cat = RowsCatalog {
            rows: vec![row("CDM", "PERSON", "A"), row("CDM", "PERSON", "B")],
        };
        assert_eq!(cat.schema("cdm").as_deref(), Some("CDM"));
        assert_eq!(cat.table("CDM", "person").unwrap().columns.len(), 2);
        assert!(cat.table("CDM", "visit").is_none());
    }

    #[test]
    fn core_errors_keep_their_kind() {
        let f = Failure::from(TranslateError::UnknownDialect("x".into()));
        assert_eq!(f.kind, "UnknownDialect");
        assert!(f.construct.is_none());
    }
}
