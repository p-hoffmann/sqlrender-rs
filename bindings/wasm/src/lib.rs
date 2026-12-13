//! WebAssembly binding of `sqlrender-core`: `translate(sql, target, options?)` for JavaScript.
//!
//! Errors are plain objects `{ kind, message, construct? }` (the JS wrapper in `js/index.js`
//! turns them into `SqlRenderError`). The conversions are in ordinary Rust functions so they
//! are unit tested natively; only the exports need a JS host.

use sqlrender_core::{TargetDialect, TranslateError, TranslateOptions};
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
            _ => "Other",
        };
        Failure::new(kind, e.to_string())
    }
}

/// The options a JS caller passes, before they become [`TranslateOptions`]. A new core option is
/// one field here, one line in `from_js` and one line in `to_core`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub temp_emulation_schema: Option<String>,
    pub session_id: Option<String>,
}

impl Options {
    fn from_js(value: &JsValue) -> Result<Self, Failure> {
        if value.is_undefined() || value.is_null() {
            return Ok(Self::default());
        }
        if !value.is_object() {
            return Err(Failure::new("InvalidOption", "options must be an object"));
        }
        Ok(Self {
            temp_emulation_schema: string_field(value, "tempEmulationSchema")?,
            session_id: string_field(value, "sessionId")?,
        })
    }

    fn to_core(&self, session_id: impl FnOnce() -> String) -> TranslateOptions {
        let mut opts = TranslateOptions::new();
        if let Some(schema) = &self.temp_emulation_schema {
            opts = opts.with_temp_emulation_schema(schema.clone());
        }
        opts.with_session_id(self.session_id.clone().unwrap_or_else(session_id))
    }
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

/// The nesting depth of `sql`: the larger of its deepest parenthesis nesting plus `CASE`
/// nesting at any point. Strings, quoted identifiers and comments are skipped.
pub fn nesting_depth(sql: &str) -> usize {
    let b = sql.as_bytes();
    let (mut i, mut depth, mut max) = (0, 0usize, 0usize);
    let mut cases = 0usize;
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
                depth += 1;
                max = max.max(depth);
            }
            b')' => depth = depth.saturating_sub(1),
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let start = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                let word = &sql[start..i];
                if word.eq_ignore_ascii_case("case") {
                    depth += 1;
                    cases += 1;
                    max = max.max(depth);
                } else if word.eq_ignore_ascii_case("end") && cases > 0 {
                    cases -= 1;
                    depth = depth.saturating_sub(1);
                }
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    max
}

fn check_depth(sql: &str) -> Result<(), Failure> {
    let depth = nesting_depth(sql);
    if depth > MAX_NESTING {
        return Err(Failure::new(
            "TooDeep",
            format!("statement is nested {depth} levels deep; at most {MAX_NESTING} are supported"),
        ));
    }
    Ok(())
}

fn translate_impl(
    sql: &str,
    target: &str,
    options: &JsValue,
    session_id: impl FnOnce() -> String,
) -> Result<String, Failure> {
    let opts = Options::from_js(options)?.to_core(session_id);
    check_depth(sql)?;
    let target = TargetDialect::from_name(target)?;
    Ok(sqlrender_core::translate(sql, target, &opts)?)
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

/// Translates OHDSI SQL into `target`; throws `{ kind, message, construct? }`.
#[wasm_bindgen(js_name = translateRaw)]
pub fn translate_raw(sql: &str, target: &str, options: JsValue) -> Result<String, JsValue> {
    thread_local! {
        static SESSION: String = random_session_id();
    }
    translate_impl(sql, target, &options, || SESSION.with(Clone::clone)).map_err(Failure::into_js)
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
    fn core_errors_keep_their_kind() {
        let f = Failure::from(TranslateError::UnknownDialect("x".into()));
        assert_eq!(f.kind, "UnknownDialect");
        assert!(f.construct.is_none());
    }
}
