//! Translation options and SqlRender-compatible session IDs.

use crate::error::TranslateError;
use std::collections::hash_map::RandomState;
use std::collections::BTreeMap;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
#[cfg(not(target_arch = "wasm32"))]
use std::time::{SystemTime, UNIX_EPOCH};

const SESSION_ID_LENGTH: usize = 8;
const ID_CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";

/// Options for [`crate::translate()`]. New options may be added in minor releases, so build
/// one with [`TranslateOptions::new`] (or `Default`) and the `with_…` methods:
///
/// ```
/// use sqlrender_core::TranslateOptions;
/// let opts = TranslateOptions::new()
///     .with_temp_emulation_schema("scratch")
///     .with_session_id("abcdefgh");
/// assert_eq!(opts.session_id.as_deref(), Some("abcdefgh"));
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct TranslateOptions {
    /// Schema for emulated temp tables. `None` means the current schema. No effect on
    /// `"hana"` input ([`crate::translate_from`]), which gets no temp table emulation.
    pub temp_emulation_schema: Option<String>,
    /// Session ID for unique temp table names. `None` uses [`global_session_id`].
    pub session_id: Option<String>,
    /// Values of HANA schema placeholders, by name: `"SCHEMA" → "cdm"` turns `$$SCHEMA$$` into
    /// the quoted identifier `"cdm"` (in the target's quoting). A placeholder without a value
    /// is kept as written. A placeholder is a whole `$$NAME$$` token; inside a string literal
    /// or a quoted identifier it is text. Read only for `"hana"` input; [`crate::translate`]
    /// and `"sql server"` input ignore it.
    pub schema_placeholders: BTreeMap<String, String>,
    /// How the `?` parameters of `"hana"` input are written. Ignored for other input.
    pub param_style: ParamStyle,
    /// The type of each `?` parameter of `"hana"` input, in order of appearance (across all
    /// statements); parameters past the end of the list are [`ParamType::Text`]. Ignored for
    /// other input.
    pub param_types: Vec<ParamType>,
    /// Key columns of the tables `"hana"` input writes with `UPSERT … WITH PRIMARY KEY`, by
    /// table name (exact for a quoted name, any case for an unquoted one; the schema is not
    /// compared, and the first matching entry is used). HANA takes them from the table's
    /// primary key; the target's `INSERT … ON CONFLICT` needs them named, so an UPSERT of a
    /// table not listed is [`crate::TranslateError::Unsupported`]. Ignored for other input.
    pub upsert_keys: BTreeMap<String, Vec<String>>,
}

/// How a `?` parameter of HANA input is written for the target.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ParamStyle {
    /// `?`, as written (JDBC, ODBC and most drivers; the usual choice for SQL Server). A
    /// statement whose target translation reorders or repeats parameters (T-SQL prints
    /// `LIMIT ? OFFSET ?` as `OFFSET ? ROWS FETCH NEXT ? ROWS ONLY`) is
    /// [`crate::TranslateError::Unsupported`], since positional values would bind wrongly.
    #[default]
    Question,
    /// `$1`, `$2`, … numbered in order of appearance (PostgreSQL and DuckDB drivers). polyglot
    /// spells a numbered parameter `@P1` for SQL Server.
    Dollar,
}

/// The type of a value bound to a `?` parameter of HANA input. A [`ParamType::Date`] or
/// [`ParamType::Timestamp`] parameter is written as `CAST(? AS DATE)` /
/// `CAST(? AS TIMESTAMP)` (in the target's type names; `DATETIME` on BigQuery), so a value
/// bound as text compares as a date; the other types are written as is, on every target.
///
/// D2E's query parameter types (`QueryObject.parameterPlaceholders[].type`) map as:
/// `text` → [`ParamType::Text`], `buffer` → [`ParamType::Binary`], `num` and `integer` →
/// [`ParamType::Number`], `time` → [`ParamType::Date`] or [`ParamType::Timestamp`], whichever
/// the attribute is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ParamType {
    #[default]
    Text,
    Number,
    Date,
    Timestamp,
    /// Bytes (a BLOB or `bytea` value), bound as the driver binds them: never cast, since a
    /// cast through text would not keep the bytes.
    Binary,
}

impl TranslateOptions {
    /// No temp emulation schema, the global session ID.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets [`Self::temp_emulation_schema`].
    pub fn with_temp_emulation_schema(mut self, schema: impl Into<String>) -> Self {
        self.temp_emulation_schema = Some(schema.into());
        self
    }

    /// Sets [`Self::session_id`] (validated when translating).
    pub fn with_session_id(mut self, id: impl Into<String>) -> Self {
        self.session_id = Some(id.into());
        self
    }

    /// Adds a value to [`Self::schema_placeholders`]: `name` without the `$$`.
    pub fn with_schema_placeholder(
        mut self,
        name: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        self.schema_placeholders.insert(name.into(), value.into());
        self
    }

    /// Sets [`Self::param_style`].
    pub fn with_param_style(mut self, style: ParamStyle) -> Self {
        self.param_style = style;
        self
    }

    /// Sets [`Self::param_types`].
    pub fn with_param_types(mut self, types: impl IntoIterator<Item = ParamType>) -> Self {
        self.param_types = types.into_iter().collect();
        self
    }

    /// Adds the key columns of `table` to [`Self::upsert_keys`].
    pub fn with_upsert_key(
        mut self,
        table: impl Into<String>,
        columns: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.upsert_keys
            .insert(table.into(), columns.into_iter().map(Into::into).collect());
        self
    }
}

/// A random session ID: 8 characters, a letter from `a-z` first, then `a-z0-9`.
///
/// On wasm32 the clock is not available and `RandomState` has no entropy source there, so the ID
/// is predictable: a binding for that target must supply its own session ID.
pub fn generate_session_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    // `SystemTime::now` panics on wasm32-unknown-unknown; that binding passes its own session id.
    #[cfg(not(target_arch = "wasm32"))]
    if let Ok(d) = SystemTime::now().duration_since(UNIX_EPOCH) {
        hasher.write_u128(d.as_nanos());
    }
    let mut bits = hasher.finish();
    let mut id = String::with_capacity(SESSION_ID_LENGTH);
    id.push(ID_CHARS[(bits % 26) as usize] as char);
    bits /= 26;
    for _ in 1..SESSION_ID_LENGTH {
        id.push(ID_CHARS[(bits % ID_CHARS.len() as u64) as usize] as char);
        bits /= ID_CHARS.len() as u64;
    }
    id
}

/// The process-wide session ID, generated once on first use (SqlRender's `globalSessionId`).
pub fn global_session_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(generate_session_id)
}

/// Validates a session ID with SqlRender's error texts.
pub(crate) fn validate_session_id(id: &str) -> Result<(), TranslateError> {
    let len = id.chars().count();
    if len != SESSION_ID_LENGTH {
        return Err(TranslateError::InvalidSessionId(format!(
            "Session ID has length {len}, should be {SESSION_ID_LENGTH}"
        )));
    }
    let mut chars = id.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_lowercase()) {
        return Err(TranslateError::InvalidSessionId(
            "Session ID does not start with a letter".into(),
        ));
    }
    if !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()) {
        return Err(TranslateError::InvalidSessionId(
            "Illegal character in session ID".into(),
        ));
    }
    Ok(())
}

/// `tempEmulationSchema + "."` when a schema is given, otherwise `""`.
pub(crate) fn temp_prefix(opts: &TranslateOptions) -> String {
    match &opts.temp_emulation_schema {
        Some(s) => format!("{s}."),
        None => String::new(),
    }
}
