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
use sqlrender_core::engine::{
    views, Catalog, Column, Engine, NType, NameScope, Options, OutputNames, Table,
};
use sqlrender_core::{Mode, ParamStyle, ParamType, TargetDialect};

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

/// `translate_between(sql, from, to, mode, catalog, param_types, param_style)`: the statements,
/// then `binds=<comma list>`, `columns=<n or empty>` and `terminated=<true|false>`. `catalog`
/// holds one `"schema\ttable\tcolumn\ttype[\tsource_type]"` per column, `param_types` the
/// neutral type names; all may be empty.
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
    to_robj(bindings::guarded_call(|| {
        translate_between(
            sql,
            from,
            to,
            mode,
            &catalog,
            &param_types,
            Some(param_style),
        )
    }))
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
