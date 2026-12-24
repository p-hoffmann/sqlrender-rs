//! What the language bindings (the R package and the JNI library) share: argument handling,
//! error texts and the guarded call. A binding converts its host's values, calls one of these,
//! and converts the result back, so both bindings behave alike and add no translation
//! behaviour.
//!
//! Errors are message strings: a core error's `Display` text, or this module's own text for an
//! argument error. Every function runs under [`guarded_call`].

use crate::engine::semantics::Question;
use crate::engine::{
    Admission, Catalog, CatalogRow, Engine, Mode, NType, NameScope, Options, ParamStyle, RowCatalog,
};
use crate::{ParamType, TargetDialect, TranslateOptions};
use std::panic::AssertUnwindSafe;

/// A binding call's outcome: the value or the error message.
pub type Result<T> = std::result::Result<T, String>;

/// Runs `f` under the core's panic guard: a panic becomes its message, so nothing unwinds into
/// the host. `f` runs on the calling thread's stack; the core switches to a larger stack only
/// where it enters the SQL engine ([`crate::guarded`]), so deep SQL cannot overflow the host's
/// stack either.
pub fn guarded_call<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    match crate::translate::guarded_on_this_stack(AssertUnwindSafe(f)) {
        Ok(result) => result,
        Err(panic) => Err(panic.to_string()),
    }
}

/// The target dialect named `name` (SqlRender's names).
pub fn dialect(name: &str) -> Result<TargetDialect> {
    TargetDialect::from_name(name).map_err(|e| e.to_string())
}

/// Translate options from the binding's optional arguments; `None` means not set (no temp
/// emulation schema; the global session id).
pub fn options(temp_schema: Option<String>, session_id: Option<String>) -> TranslateOptions {
    let mut opts = TranslateOptions::new();
    if let Some(schema) = temp_schema {
        opts = opts.with_temp_emulation_schema(schema);
    }
    if let Some(id) = session_id {
        opts = opts.with_session_id(id);
    }
    opts
}

/// Parameters given as parallel name and value lists, paired; different lengths are an error.
pub fn params<'a, S: AsRef<str>>(
    names: &'a [S],
    values: &'a [S],
) -> Result<Vec<(&'a str, &'a str)>> {
    if names.len() != values.len() {
        return Err(format!(
            "{} parameter names but {} values",
            names.len(),
            values.len()
        ));
    }
    Ok(names
        .iter()
        .map(AsRef::as_ref)
        .zip(values.iter().map(AsRef::as_ref))
        .collect())
}

/// [`crate::translate()`] to the dialect named `target`.
pub fn translate(sql: &str, target: &str, opts: &TranslateOptions) -> Result<String> {
    guarded_call(|| crate::translate(sql, dialect(target)?, opts).map_err(|e| e.to_string()))
}

/// [`crate::translate_from()`] from the dialect named `source` to the dialect named `target`.
pub fn translate_from(
    sql: &str,
    source: &str,
    target: &str,
    opts: &TranslateOptions,
) -> Result<String> {
    guarded_call(|| crate::translate_from(sql, source, target, opts).map_err(|e| e.to_string()))
}

/// [`crate::translate_single_statement()`] to the dialect named `target`.
pub fn translate_single(sql: &str, target: &str, opts: &TranslateOptions) -> Result<String> {
    guarded_call(|| {
        crate::translate_single_statement(sql, dialect(target)?, opts).map_err(|e| e.to_string())
    })
}

/// [`crate::render()`] with the parameters as parallel name and value lists ([`params`]).
pub fn render<S: AsRef<str>>(sql: &str, names: &[S], values: &[S]) -> Result<String> {
    guarded_call(|| crate::render(sql, &params(names, values)?).map_err(|e| e.to_string()))
}

/// [`crate::render_check()`] for the parameter names: SqlRender's `check` does not use the
/// values.
pub fn render_check<S: AsRef<str>>(sql: &str, names: &[S]) -> Result<Vec<String>> {
    guarded_call(|| {
        let pairs: Vec<(&str, &str)> = names.iter().map(|n| (n.as_ref(), "")).collect();
        Ok(crate::render_check(sql, &pairs))
    })
}

/// [`crate::translate_check()`] for the dialect named `target`.
pub fn translate_check(sql: &str, target: &str) -> Result<Vec<String>> {
    guarded_call(|| Ok(crate::translate_check(sql, dialect(target)?)))
}

/// [`crate::split_sql()`].
pub fn split(sql: &str) -> Result<Vec<String>> {
    guarded_call(|| Ok(crate::split_sql(sql)))
}

/// [`crate::spark_insert_targets()`].
pub fn spark_insert_targets(sql: &str) -> Result<Vec<String>> {
    guarded_call(|| crate::spark_insert_targets(sql).map_err(|e| e.to_string()))
}

/// [`crate::spark_handle_insert()`] with the table columns given as parallel lists: the
/// columns of `tables[i]` are `columns[i]`, `None` where the lookup failed. A target not in
/// `tables` counts as a failed lookup; different lengths are an error.
pub fn spark_handle_insert<S: AsRef<str>>(
    sql: &str,
    tables: &[S],
    columns: &[Option<Vec<String>>],
) -> Result<String> {
    if tables.len() != columns.len() {
        return Err(format!(
            "{} tables but {} column lists",
            tables.len(),
            columns.len()
        ));
    }
    let lookup = |target: &str| {
        tables
            .iter()
            .position(|t| t.as_ref() == target)
            .and_then(|i| columns[i].clone())
    };
    guarded_call(|| crate::spark_handle_insert(sql, &lookup).map_err(|e| e.to_string()))
}

/// [`crate::translate_between()`] over string arguments: `from` and `to` are engine names
/// ([`Engine::lookup`]), `mode` a [`Mode`] name and `param_style` a [`ParamStyle`] name (both
/// ignoring case; `None` or blank: `question`, and in `exact` the style the target reads:
/// `question` where it has `?` parameters, else `dollar`). `catalog_rows` are the target's
/// catalog, `schema\ttable\tcolumn\ttype[\tsource_type]` each ([`CatalogRow::split`]; none:
/// no catalog), and `param_types` the neutral type of each positional parameter, both read by
/// [`neutral_type`]. The result is the statements followed by five elements:
/// `binds=<comma list>`, `columns=<n or empty>`, `terminated=<true|false>`, `mode=<name>` (the
/// mode that ran: `preserving` where `exact` had no catalog rows) and `admits=<rules>`, what
/// the parameters' values must be for an `exact` translation to hold (one `used:ascii:max`
/// rule per parameter type).
///
/// `exact` takes the parameter types as [`Options::params`] and resolves a one-part table name
/// in the catalog's schema when it has one. It reads the catalog through
/// [`crate::engine::views::NATIVE`] (each engine its own tables of the same names) and names
/// the result's columns as written: trex's HANA scan and positional names belong to
/// [`crate::translate_duckdb_to_hana()`] alone, so a pair proven only through them (DuckDB to
/// HANA) declines here. Other modes take the types as SqlRender's types of HANA's `?`
/// parameters. Errors are the core's (or the argument's) text, never a parameter value.
pub fn translate_between<S: AsRef<str>>(
    sql: &str,
    from: &str,
    to: &str,
    mode: &str,
    catalog_rows: &[S],
    param_types: &[S],
    param_style: Option<&str>,
) -> Result<Vec<String>> {
    guarded_call(|| {
        let from = Engine::lookup(from).map_err(|e| e.to_string())?;
        let to = Engine::lookup(to).map_err(|e| e.to_string())?;
        let mode = mode.parse::<Mode>().map_err(|e| e.to_string())?;
        let style = match param_style.map(str::trim).filter(|s| !s.is_empty()) {
            None if mode == Mode::Exact => exact_style(to),
            None => ParamStyle::Question,
            Some(s) => s.parse::<ParamStyle>().map_err(|e| e.to_string())?,
        };
        let types = param_types
            .iter()
            .map(|t| neutral_type(t.as_ref()))
            .collect::<Result<Vec<_>>>()?;
        let catalog = row_catalog(catalog_rows)?;
        let mut opts = Options {
            mode,
            catalog: (!catalog.is_empty()).then_some(&catalog as &dyn Catalog),
            param_style: style,
            ..Options::default()
        };
        if mode == Mode::Exact {
            // Exact reads no SqlRender option (and declines one that is set).
            let only = match catalog.schemas()[..] {
                [schema] => Some(schema.to_string()),
                _ => None,
            };
            opts.names = NameScope {
                catalog_alias: None,
                default_schema: only,
            };
            opts.params = types;
        } else {
            opts.sqlrender = TranslateOptions::new()
                .with_param_style(style)
                .with_param_types(types.iter().map(param_type));
        }
        let out = crate::translate_between(sql, from, to, &opts).map_err(|e| e.to_string())?;
        let binds: Vec<String> = out.binds.iter().map(usize::to_string).collect();
        let mut result = out.statements;
        result.push(format!("binds={}", binds.join(",")));
        result.push(format!(
            "columns={}",
            out.columns.map(|c| c.to_string()).unwrap_or_default()
        ));
        result.push(format!("terminated={}", out.terminated));
        result.push(format!("mode={}", out.mode.name()));
        result.push(admits_element(&out.admits));
        Ok(result)
    })
}

/// `admits=<rules>`: one rule per parameter type the caller gave, in order, separated by `,`
/// (none: empty), each `<used>:<ascii>:<max>` ([`ValueRule`](crate::engine::ValueRule)):
/// `used` whether the statement binds the parameter, `ascii` whether a text value must be
/// ASCII, `max` the longest text value in UTF-16 code units (empty: no limit). A used
/// parameter's value must also be `NULL` or of its type (a text, or an integer within the
/// integer type's range); one of any other type admits no value ([`Admission::admits`]). Types
/// and limits only, never a value.
fn admits_element(admits: &Admission) -> String {
    let rules: Vec<String> = admits
        .rules
        .iter()
        .map(|r| {
            let max = r.max_text_units.map(|n| n.to_string()).unwrap_or_default();
            format!("{}:{}:{max}", r.used, r.ascii)
        })
        .collect();
    format!("admits={}", rules.join(","))
}

/// The parameter style an `Exact` translation into `to` writes where the caller names none:
/// `?` where `to` reads it, else `$n`.
fn exact_style(to: Engine) -> ParamStyle {
    let question = crate::ast::engines::profile(to)
        .semantics
        .is_some_and(|s| s.params.question != Question::None);
    if question {
        ParamStyle::Question
    } else {
        ParamStyle::Dollar
    }
}

/// The catalog of [`translate_between`]'s rows; an error names the row's index (from 0).
fn row_catalog<S: AsRef<str>>(rows: &[S]) -> Result<RowCatalog> {
    rows.iter()
        .enumerate()
        .map(|(i, row)| {
            let (mut row, source) = CatalogRow::split(row.as_ref()).map_err(|_| {
                format!(
                    "catalog row {i}: expected schema, table, column, type[, source type] \
                     separated by tabs"
                )
            })?;
            row.source_type = source
                .map(neutral_type)
                .transpose()
                .map_err(|e| format!("catalog row {i}: {e}"))?;
            Ok(row)
        })
        .collect()
}

/// A neutral type name as [`translate_between`] takes it: [`NType`]'s names (its `FromStr`),
/// `boolean`, and any other name an opaque type, upper-cased. Arguments in parentheses that
/// are not numbers, or that a neutral type does not take (`decimal(300)`), are an error.
pub fn neutral_type(name: &str) -> Result<NType> {
    if let Ok(t) = name.parse::<NType>() {
        return Ok(t);
    }
    let invalid = || format!("invalid type '{name}'");
    let t = name.trim();
    if t.eq_ignore_ascii_case("boolean") {
        return Ok(NType::Bool);
    }
    if let Some((base, rest)) = t.split_once('(') {
        let args = rest.strip_suffix(')').ok_or_else(invalid)?;
        let base = base.trim();
        let neutral = base.parse::<NType>().is_ok()
            || base.eq_ignore_ascii_case("char")
            || base.eq_ignore_ascii_case("opaque");
        if neutral || args.split(',').any(|a| a.trim().parse::<u32>().is_err()) {
            return Err(invalid());
        }
    }
    Ok(NType::Opaque(t.to_ascii_uppercase()))
}

/// SqlRender's type of a HANA `?` parameter of neutral type `t`.
fn param_type(t: &NType) -> ParamType {
    match t {
        NType::Int { .. } | NType::Decimal { .. } | NType::Float { .. } => ParamType::Number,
        NType::Date => ParamType::Date,
        NType::Timestamp { .. } => ParamType::Timestamp,
        NType::Opaque(n) if matches!(n.as_str(), "BINARY" | "BLOB" | "BYTEA") => ParamType::Binary,
        _ => ParamType::Text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::ValueRule;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn guarded_call_passes_values_and_errors_through() {
        assert_eq!(guarded_call(|| Ok::<_, String>(7)), Ok(7));
        assert_eq!(
            guarded_call(|| Err::<i32, _>("boom".to_string())),
            Err("boom".to_string())
        );
    }

    #[test]
    fn guarded_call_turns_a_panic_into_an_error() {
        let err = guarded_call::<String>(|| panic!("test panic")).unwrap_err();
        assert!(err.contains("test panic"), "{err}");
    }

    /// Runs `f` on a new thread with `stack` bytes of stack.
    fn on_thread<T: Send + 'static>(stack: usize, f: impl FnOnce() -> T + Send + 'static) -> T {
        std::thread::Builder::new()
            .stack_size(stack)
            .spawn(f)
            .unwrap()
            .join()
            .unwrap()
    }

    #[test]
    fn calls_that_do_not_enter_the_engine_run_on_a_small_stack_without_switching() {
        const SMALL: usize = 256 * 1024;
        on_thread(SMALL, || {
            // No new segment: less stack left than the thread has.
            let left = guarded_call(|| Ok(stacker::remaining_stack().unwrap())).unwrap();
            assert!(left < SMALL, "switched stacks: {left} bytes left");

            let depth = 500;
            let template = format!(
                "SELECT {}1{} FROM t;",
                "{@a == 1}?{".repeat(depth),
                "}:{0}".repeat(depth)
            );
            let rendered = render(&template, &["a"], &["1"]).unwrap();
            assert_eq!(rendered, "SELECT 1 FROM t;");
            assert_eq!(render_check(&template, &["a"]), Ok(vec![]));

            let sql = "SELECT 1;\n".repeat(depth);
            assert_eq!(split(&sql).unwrap().len(), depth);
            assert_eq!(crate::split_sql(&sql).len(), depth);
        });
    }

    #[test]
    fn options_maps_none_to_unset() {
        assert_eq!(options(None, None), TranslateOptions::new());
        assert_eq!(
            options(Some("scratch".into()), Some("abc".into())),
            TranslateOptions::new()
                .with_session_id("abc")
                .with_temp_emulation_schema("scratch")
        );
    }

    #[test]
    fn params_pairs_names_with_values() {
        let names = s(&["a", "b"]);
        assert_eq!(
            params(&names, &s(&["1", "2"])).unwrap(),
            vec![("a", "1"), ("b", "2")]
        );
        assert_eq!(
            params(&names, &s(&["1"])).unwrap_err(),
            "2 parameter names but 1 values"
        );
    }

    #[test]
    fn translate_equals_core() {
        let sql = "SELECT TOP 10 * FROM #tmp;";
        let opts = options(Some("scratch".into()), Some("abcdefgh".into()));
        for target in ["postgresql", "oracle", "sql server"] {
            let d = TargetDialect::from_name(target).unwrap();
            assert_eq!(
                translate(sql, target, &opts),
                crate::translate(sql, d, &opts).map_err(|e| e.to_string()),
                "{target}"
            );
            assert_eq!(
                translate_from(sql, "sql server", target, &opts),
                crate::translate(sql, d, &opts).map_err(|e| e.to_string()),
                "{target}"
            );
            assert_eq!(
                translate_single(sql, target, &opts),
                crate::translate_single_statement(sql, d, &opts).map_err(|e| e.to_string()),
                "{target}"
            );
        }
    }

    #[test]
    fn errors_are_the_core_error_texts() {
        let unknown = TargetDialect::from_name("nosuchdb")
            .unwrap_err()
            .to_string();
        let opts = TranslateOptions::new();
        assert_eq!(
            translate("SELECT 1;", "nosuchdb", &opts),
            Err(unknown.clone())
        );
        assert_eq!(
            translate_single("SELECT 1", "nosuchdb", &opts),
            Err(unknown.clone())
        );
        assert_eq!(translate_check("SELECT 1", "nosuchdb"), Err(unknown));
        let sql = "SELECT ROW_NUMBER() OVER CONVERT(VARBINARY, val, 1) rn WHERE rn <= 1";
        let expected = crate::translate(sql, TargetDialect::PostgreSql, &opts)
            .unwrap_err()
            .to_string();
        assert_eq!(translate(sql, "postgresql", &opts), Err(expected));
    }

    #[test]
    fn spark_insert_equals_core() {
        let sql = "INSERT INTO t (b) VALUES (1);\nINSERT INTO u (a) SELECT 1;";
        assert_eq!(
            spark_insert_targets(sql),
            Ok(vec!["t".to_string(), "u".to_string()])
        );
        let cols = |t: &str| (t == "t").then(|| s(&["a", "b"]));
        assert_eq!(
            spark_handle_insert(sql, &["t", "u"], &[Some(s(&["a", "b"])), None]),
            crate::spark_handle_insert(sql, &cols).map_err(|e| e.to_string())
        );
        // A target missing from the tables is a failed lookup.
        assert_eq!(
            spark_handle_insert(sql, &["t"], &[Some(s(&["a", "b"]))]),
            crate::spark_handle_insert(sql, &cols).map_err(|e| e.to_string())
        );
        assert_eq!(
            spark_handle_insert(sql, &["t"], &[]),
            Err("1 tables but 0 column lists".to_string())
        );
    }

    #[test]
    fn render_and_checks_equal_core() {
        let sql = "SELECT * FROM @a WHERE x = @b;";
        assert_eq!(
            render(sql, &["a", "b"], &["t", "1"]),
            Ok("SELECT * FROM t WHERE x = 1;".to_string())
        );
        assert_eq!(render::<&str>(sql, &[], &[]), Ok(sql.to_string()));
        assert_eq!(
            render(sql, &["a"], &[]),
            Err("1 parameter names but 0 values".to_string())
        );
        assert_eq!(
            render_check("SELECT @a;", &["a", "b"]),
            Ok(vec!["Parameter 'b' not found in SQL".to_string()])
        );
        let long =
            "CREATE TABLE #abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij (x INT);";
        let expected = crate::translate_check(long, TargetDialect::Oracle);
        assert!(!expected.is_empty());
        assert_eq!(translate_check(long, "oracle"), Ok(expected));
        let two = "SELECT 1; SELECT 2;";
        assert_eq!(split(two), Ok(crate::split_sql(two)));
    }

    #[test]
    fn neutral_types_take_any_other_name_as_opaque() {
        assert_eq!(neutral_type("int32"), Ok("int32".parse().unwrap()));
        assert_eq!(neutral_type(" Boolean "), Ok(NType::Bool));
        assert_eq!(
            neutral_type("integer"),
            Ok(NType::Opaque("INTEGER".to_string()))
        );
        assert_eq!(
            neutral_type("varbinary(8)"),
            Ok(NType::Opaque("VARBINARY(8)".to_string()))
        );
        for bad in ["text(x)", "decimal(300)", "decimal(1,2,3)", "x(1"] {
            assert_eq!(
                neutral_type(bad),
                Err(format!("invalid type '{bad}'")),
                "{bad}"
            );
        }
    }

    #[test]
    fn translate_between_names_bad_arguments() {
        let none: [&str; 0] = [];
        let call = |mode: &str, rows: &[&str], types: &[&str], style: Option<&str>| {
            translate_between("SELECT 1", "sql server", "oracle", mode, rows, types, style)
        };
        assert_eq!(
            call("fuzzy", &none, &none, None),
            Err("unknown mode 'fuzzy'; valid modes: compatible, preserving, exact".to_string())
        );
        assert_eq!(
            call("compatible", &none, &none, Some("named")),
            Err("unknown parameter style; valid styles: question, dollar".to_string())
        );
        assert_eq!(
            call(
                "exact",
                &["CDM\tPERSON\tPERSON_ID\tINTEGER", "CDM\tPERSON"],
                &none,
                None
            ),
            Err(
                "catalog row 1: expected schema, table, column, type[, source type] separated \
                 by tabs"
                    .to_string()
            )
        );
        assert_eq!(
            call(
                "exact",
                &["CDM\tPERSON\tPERSON_ID\tINTEGER\ttext(x)"],
                &none,
                None
            ),
            Err("catalog row 0: invalid type 'text(x)'".to_string())
        );
    }

    #[test]
    fn translate_between_compatible_equals_translate() {
        let sql = "SELECT TOP 10 * FROM t; USE my_schema;";
        let none: [&str; 0] = [];
        let out = translate_between(
            sql,
            "sql server",
            "oracle",
            " Compatible",
            &none,
            &none,
            None,
        )
        .unwrap();
        let (statements, trailer) = out.split_at(out.len() - 5);
        let opts = TranslateOptions::new();
        assert_eq!(
            format!("{};", statements.join(";\n")),
            crate::translate(sql, TargetDialect::Oracle, &opts).unwrap()
        );
        assert_eq!(
            trailer,
            [
                "binds=",
                "columns=",
                "terminated=true",
                "mode=compatible",
                "admits="
            ]
        );
    }

    /// The mode that ran and the parameters' rules follow the statements: `exact` without
    /// catalog rows runs `preserving`, with no rules; each rule is `used:ascii:max`.
    #[test]
    fn translate_between_reports_mode_and_admits() {
        let none: [&str; 0] = [];
        let out = translate_between(
            "SELECT a FROM t",
            "hana",
            "duckdb",
            "exact",
            &none,
            &none,
            None,
        )
        .unwrap();
        assert_eq!(out[out.len() - 2..], ["mode=preserving", "admits="]);
        let rule = ValueRule {
            ty: NType::Text {
                max_units: None,
                fixed: false,
            },
            used: true,
            ascii: true,
            max_text_units: Some(5000),
        };
        let unused = ValueRule {
            ty: NType::Int {
                bits: 32,
                signed: true,
            },
            used: false,
            ascii: false,
            max_text_units: None,
        };
        let admits = Admission {
            rules: vec![rule, unused],
        };
        assert_eq!(
            admits_element(&admits),
            "admits=true:true:5000,false:false:"
        );
    }

    /// Exact reads the catalog natively, names the result as written and writes the
    /// parameters as the target reads them: PostgreSQL to HANA (`?`), DuckDB to PostgreSQL
    /// (`$n`) and HANA to DuckDB translate; DuckDB to HANA, proven through trex's scan only,
    /// declines.
    #[cfg(feature = "exact")]
    #[test]
    fn translate_between_exact_reads_natively() {
        let none: [&str; 0] = [];
        let out = translate_between(
            "select person_id from person where person_id = $1",
            "postgresql",
            "hana",
            "exact",
            &["CDM\tPERSON\tPERSON_ID\tINTEGER"],
            &["int64"],
            None,
        )
        .unwrap();
        let (statements, trailer) = out.split_at(out.len() - 5);
        assert_eq!(statements.len(), 1, "{out:?}");
        let sql = &statements[0];
        assert!(sql.contains(r#""CDM"."PERSON""#), "{sql}");
        assert!(sql.contains('?') && !sql.contains("$1"), "{sql}");
        assert!(!sql.contains(r#""c1""#), "{sql}");
        assert_eq!(
            trailer,
            [
                "binds=0",
                "columns=1",
                "terminated=false",
                "mode=exact",
                "admits=true:false:"
            ]
        );

        let out = translate_between(
            "select person_id from person where person_id = $1",
            "duckdb",
            "postgresql",
            "exact",
            &["cdm\tperson\tperson_id\tINTEGER"],
            &["int32"],
            None,
        )
        .unwrap();
        assert!(out[0].contains("$1") && !out[0].contains('?'), "{out:?}");
        assert_eq!(
            out[1..],
            [
                "binds=0",
                "columns=1",
                "terminated=false",
                "mode=exact",
                "admits=true:false:"
            ]
        );

        let out = translate_between(
            r#"SELECT "PERSON_ID" FROM "CDM"."PERSON" ORDER BY "PERSON_ID""#,
            "hana",
            "duckdb",
            "exact",
            &["CDM\tPERSON\tPERSON_ID\tINTEGER"],
            &none,
            None,
        )
        .unwrap();
        assert!(out[0].contains("NULLS FIRST"), "{out:?}");
        assert_eq!(
            out[1..],
            [
                "binds=",
                "columns=1",
                "terminated=false",
                "mode=exact",
                "admits="
            ]
        );

        let err = translate_between(
            "select person_id from person",
            "duckdb",
            "hana",
            "exact",
            &["CDM\tPERSON\tPERSON_ID\tBIGINT"],
            &none,
            None,
        )
        .unwrap_err();
        assert!(err.contains("through the native view"), "{err}");
    }
}
