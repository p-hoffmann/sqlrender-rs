//! The `"ohdsi"` read dialect (T-SQL plus the source-side hook) and one write dialect per
//! target profile (`"ohdsi-duckdb"`, `"ohdsi-postgresql"`, …: the built-in ones plus the
//! target-side hook; see [`super::profile`]).
//!
//! ## Read dialect
//!
//! A custom dialect's `preprocess_fn` replaces the base dialect's preprocessing and its
//! `transform_fn` replaces the base per-node transform. polyglot runs both only in the
//! source-side step of `transpile` (`preprocess` then a recursive `transform`), before its
//! cross-dialect normalisation and the target dialect's own transform. So:
//!
//! - `preprocess_fn` = OHDSI pipeline, then `Dialect::get(TSQL).transform` (T-SQL's full
//!   built-in preprocess + per-node transform);
//! - `transform_fn` = identity, so T-SQL's per-node transform is not applied twice.
//!
//! Three fixed steps sit between the two, in one walk before T-SQL's transform ([`park`]) and
//! one after it ([`unpark`]):
//!
//! - [`protect_params`] turns unrendered SqlRender parameters (`@name`, parsed as a column)
//!   into `@`-style parameters, so targets that give `@` another meaning (DuckDB's `@x` is
//!   `ABS(x)`) still emit `@name`;
//! - `BOOLEAN` is parked as [`BOOLEAN_PARKED`] while T-SQL's transform runs and restored
//!   after it, so it is not mapped to T-SQL's `BIT`: SqlRender passes `BOOLEAN` through, and
//!   a PostgreSQL `BIT` column rejects boolean values;
//! - [`keep_native_strftime`] keeps a written `STRFTIME(…)` call as it is: T-SQL has no
//!   `STRFTIME`, so it is the target's own (SQLite's `strftime(fmt, value)`), which SqlRender
//!   passes through, while polyglot reads it in DuckDB's `(value, fmt)` order and swaps it for
//!   SQLite.
//!
//! For SQL without `@name` columns, `BOOLEAN` types or `STRFTIME` calls and with an empty
//! pipeline this is exactly the built-in tsql source step, which the
//! `empty_pipeline_matches_polyglot_transpile` test pins.
//!
//! ## Write dialects
//!
//! polyglot runs the *target* dialect's `preprocess` + per-node transform after its
//! cross-dialect normalisation, then generates. A write dialect based on a built-in dialect
//! (the profile's `base`) with `preprocess_fn` = OHDSI pre-target pipeline, built-in target
//! transform, then the OHDSI target pipeline, and `transform_fn` = identity therefore sees
//! exactly the tree the generator will print. Its generator settings differ from the built-in
//! ones only where SqlRender's spelling is equally valid on the target (see
//! [`writer_settings`]).

use super::profile::{IMPALA_WRITER, IRIS_WRITER, NETEZZA_WRITER, PROFILES};
use super::Side;
use polyglot_sql::expressions::{DataType, Parameter, ParameterStyle};
use polyglot_sql::generator::{GeneratorConfig, NormalizeFunctions};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{CustomDialectBuilder, Dialect, DialectType, Expression};
use std::sync::OnceLock;

pub(super) const NAME: &str = "ohdsi";

/// Whether `name` is one of the dialects this module registers with polyglot.
pub(super) fn is_internal(name: &str) -> bool {
    std::iter::once(NAME)
        .chain(PROFILES.iter().map(|p| p.writer))
        .any(|n| n.eq_ignore_ascii_case(name))
}

/// Registers the OHDSI dialects once per process. A failed registration (e.g. a name is
/// already taken in this process) is reported on every call instead of panicking.
pub(super) fn ensure_registered() -> polyglot_sql::Result<()> {
    static REGISTERED: OnceLock<Result<(), String>> = OnceLock::new();
    REGISTERED
        .get_or_init(|| {
            register_reader()?;
            PROFILES
                .iter()
                .try_for_each(|p| register_writer(p.writer, p.base))
        })
        .clone()
        .map_err(polyglot_sql::Error::Internal)
}

fn register_reader() -> Result<(), String> {
    CustomDialectBuilder::new(NAME)
        .based_on(DialectType::TSQL)
        .preprocess_fn(|expr| {
            let expr = super::run_active(Side::Source, expr)?;
            let expr = park(expr)?;
            let expr = Dialect::get(DialectType::TSQL).transform(expr)?;
            unpark(expr)
        })
        .transform_fn(Ok)
        .register()
        .map_err(|e| e.to_string())
}

fn register_writer(name: &'static str, base: DialectType) -> Result<(), String> {
    CustomDialectBuilder::new(name)
        .based_on(base)
        .preprocess_fn(move |expr| {
            let expr = super::run_active(Side::PreTarget, expr)?;
            let expr = Dialect::get(base).transform(expr)?;
            super::run_active(Side::Target, expr)
        })
        .transform_fn(Ok)
        .generator_config_modifier(move |c| writer_settings(c, base, name))
        .register()
        .map_err(|e| e.to_string())
}

/// Generator settings of the OHDSI write dialects, by base dialect and writer name (impala,
/// netezza and iris are written through Hive, PostgreSQL and generic SQL with their settings,
/// except where SqlRender's impala, netezza or iris output differs). SqlRender rewrites text,
/// so whatever it does not replace keeps its spelling; each change here is equally valid on the target, or
/// (impala, netezza, iris) keeps SqlRender's spelling.
fn writer_settings(c: &mut GeneratorConfig, base: DialectType, writer: &str) {
    // Function names keep the case they were written (or emitted by a transform) in.
    c.normalize_functions = NormalizeFunctions::None;
    if matches!(base, DialectType::DuckDB | DialectType::SQLite) {
        // `ALTER TABLE t ADD a INT`: DuckDB's and SQLite's COLUMN keyword is optional.
        c.alter_table_include_column_keyword = false;
    }
    if writer == IMPALA_WRITER || writer == NETEZZA_WRITER || writer == IRIS_WRITER {
        // `ALTER TABLE t ADD a INT`, as SqlRender keeps it (it has no impala, netezza or iris
        // row for it; IRIS rejects the generic `ADD COLUMN a INT, ADD COLUMN b INT`).
        c.alter_table_include_column_keyword = false;
    }
    if base == DialectType::BigQuery {
        // SqlRender lower-cases the whole statement before its BigQuery rules
        // (`bigQueryLowerCase`); the text a rule writes keeps its case (`transforms::bigquery`
        // prints it as written).
        c.uppercase_keywords = false;
        c.normalize_functions = NormalizeFunctions::Lower;
    }
}

/// The steps before T-SQL's transform, in one walk: each node goes through
/// [`protect_params`], [`keep_native_strftime`] and [`park_boolean`] (each changes a kind of
/// node the others leave alone, so their order does not matter).
fn park(expr: Expression) -> polyglot_sql::Result<Expression> {
    transform_all(expr, &|e| {
        Ok(each_type(
            keep_native_strftime(protect_params(e)),
            &park_boolean,
        ))
    })
}

/// The step after T-SQL's transform: what [`park`] parked is restored.
fn unpark(expr: Expression) -> polyglot_sql::Result<Expression> {
    transform_all(expr, &|e| Ok(each_type(e, &unpark_boolean)))
}

/// An unquoted `@name` column (an unrendered SqlRender parameter) becomes an `@`-style
/// parameter. A quoted identifier (`[@x]`, `"@x"`) is a name, not a parameter.
fn protect_params(e: Expression) -> Expression {
    match e {
        Expression::Column(c)
            if c.table.is_none() && !c.name.quoted && c.name.name.starts_with('@') =>
        {
            Expression::Parameter(Box::new(Parameter {
                name: Some(c.name.name[1..].to_string()),
                index: None,
                style: ParameterStyle::At,
                quoted: false,
                string_quoted: false,
                expression: None,
            }))
        }
        other => other,
    }
}

/// An unqualified `STRFTIME(…)` call the source passes did not build (theirs are already
/// marked as written for the target) is marked as retaining T-SQL call semantics, so
/// polyglot's passes leave it alone (its arguments are still visited) and its generator
/// prints it with its arguments in written order. T-SQL has no `STRFTIME`, so such a call is
/// target SQL written into the source: SQLite's `strftime(fmt, value)` would otherwise be read
/// in DuckDB's `(value, fmt)` order and come out swapped.
fn keep_native_strftime(e: Expression) -> Expression {
    match e {
        Expression::Function(mut f)
            if f.source_dialect.is_none()
                && f.qualified_name.is_empty()
                && f.name.eq_ignore_ascii_case("STRFTIME") =>
        {
            f.source_dialect = Some(DialectType::TSQL);
            Expression::Function(f)
        }
        other => other,
    }
}

/// The type name `BOOLEAN` is parked as while T-SQL's transform runs (which maps
/// `BOOLEAN` to `BIT` and leaves named types it does not know alone). No type parses to
/// this name; it is a marker like the passes' (listed in `transforms::MARKERS`).
pub(super) const BOOLEAN_PARKED: &str = "ohdsi:parked-boolean";

fn park_boolean(t: &mut DataType) {
    if *t == DataType::Boolean {
        *t = DataType::Custom {
            name: BOOLEAN_PARKED.to_string(),
        };
    }
}

fn unpark_boolean(t: &mut DataType) {
    if matches!(t, DataType::Custom { name } if name == BOOLEAN_PARKED) {
        *t = DataType::Boolean;
    }
}

/// `f` applied to the type of the node `e`: of a cast, of a bare type or of the columns it
/// defines.
fn each_type(e: Expression, f: &impl Fn(&mut DataType)) -> Expression {
    match e {
        Expression::Cast(mut c) => {
            f(&mut c.to);
            Expression::Cast(c)
        }
        Expression::TryCast(mut c) => {
            f(&mut c.to);
            Expression::TryCast(c)
        }
        Expression::SafeCast(mut c) => {
            f(&mut c.to);
            Expression::SafeCast(c)
        }
        Expression::DataType(mut t) => {
            f(&mut t);
            Expression::DataType(t)
        }
        mut other => {
            super::transforms::types::each_column_type(&mut other, f);
            other
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::{duck, pg, tr};
    use crate::TargetDialect;

    #[test]
    fn unquoted_at_names_are_parameters() {
        assert_eq!(duck("SELECT @x FROM t"), "SELECT @x FROM t");
        assert_eq!(pg("SELECT @x FROM t"), "SELECT @x FROM t");
    }

    #[test]
    fn quoted_at_names_stay_identifiers() {
        assert_eq!(
            duck("SELECT [@x], \"@y\" FROM t"),
            "SELECT \"@x\", \"@y\" FROM t"
        );
        assert_eq!(pg("SELECT [@x] FROM t"), "SELECT \"@x\" FROM t");
    }

    /// `BOOLEAN` stays `BOOLEAN` (SqlRender passes it through) instead of T-SQL's `BIT`, which
    /// PostgreSQL rejects for a `TRUE` value; `BIT` keeps its mapping.
    #[test]
    fn boolean_type_is_kept() {
        assert_eq!(
            pg("CREATE TABLE t (b BOOLEAN)"),
            "CREATE TABLE t (b BOOLEAN)"
        );
        assert_eq!(
            duck("CREATE TABLE t (b BOOLEAN)"),
            "CREATE TABLE t (b BOOLEAN)"
        );
        assert_eq!(
            pg("SELECT CAST(x AS BOOLEAN) FROM t"),
            "SELECT CAST(x AS BOOLEAN) FROM t"
        );
        assert_eq!(
            pg("ALTER TABLE t ADD b BOOLEAN"),
            "ALTER TABLE t ADD COLUMN b BOOLEAN"
        );
        let sql = "CREATE TABLE #t (b BOOLEAN); SELECT CAST(x AS BOOLEAN) FROM t";
        for target in [
            TargetDialect::PostgreSql,
            TargetDialect::DuckDb,
            TargetDialect::Snowflake,
            TargetDialect::Spark,
            TargetDialect::BigQuery,
        ] {
            let out = tr(sql, target).to_uppercase();
            assert!(out.contains("BOOLEAN"), "{target:?}: {out}");
            assert!(!out.contains("BIT"), "{target:?}: {out}");
        }
        assert_eq!(
            tr("CREATE TABLE t (b BOOLEAN)", TargetDialect::Oracle),
            "CREATE TABLE t (b BOOLEAN)"
        );
        assert_eq!(pg("CREATE TABLE t (b BIT)"), "CREATE TABLE t (b BIT)");
    }

    /// `ALTER TABLE … ALTER COLUMN b BOOLEAN` keeps `BOOLEAN` too, as an added column does.
    #[test]
    fn altered_column_boolean_type_is_kept() {
        let sql = "ALTER TABLE t ALTER COLUMN b BOOLEAN";
        let mut wrong = Vec::new();
        for target in [
            TargetDialect::PostgreSql,
            TargetDialect::DuckDb,
            TargetDialect::TrexDb,
            TargetDialect::Snowflake,
            TargetDialect::Spark,
        ] {
            let out = tr(sql, target).to_uppercase();
            if !out.contains("BOOLEAN") || out.contains("BIT") {
                wrong.push(format!("{target:?}: {out}"));
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    }

    /// `TRUE` / `FALSE` reach the target as its own boolean literal instead of T-SQL's `1` /
    /// `0` (PostgreSQL rejects an integer for a `BOOLEAN` column); SqlRender passes them
    /// through. The SQL Server family, Oracle (no boolean literal before 23ai) and IRIS (no
    /// `TRUE` keyword; its booleans are `1` / `0`) keep `1` / `0`. Every output is free of
    /// markers and parses as the target's SQL.
    #[test]
    fn boolean_literals_are_the_targets() {
        use crate::ast::profile::profile;
        use crate::TargetDialect as T;
        assert_eq!(
            pg("INSERT INTO t (b) VALUES (TRUE)"),
            "INSERT INTO t (b) VALUES (TRUE)"
        );
        assert_eq!(
            pg("SELECT a FROM t WHERE b = TRUE OR c = FALSE"),
            "SELECT a FROM t WHERE b = TRUE OR c = FALSE"
        );
        assert_eq!(
            duck("SELECT a FROM t WHERE b = TRUE OR c = FALSE"),
            "SELECT a FROM t WHERE b = TRUE OR c = FALSE"
        );
        let sql = "SELECT a FROM t WHERE b = TRUE OR c = FALSE";
        let mut wrong = Vec::new();
        for target in crate::supported_dialects() {
            let out = tr(sql, *target);
            let keeps_numbers = matches!(
                target,
                T::SqlServer | T::Pdw | T::Synapse | T::Oracle | T::Iris
            );
            let upper = out.to_ascii_uppercase();
            let ok = if keeps_numbers {
                upper.contains("B = 1 OR C = 0")
            } else {
                upper.contains("B = TRUE OR C = FALSE")
            };
            let parses = polyglot_sql::parse_by_name(&out, profile(*target).plain).is_ok();
            if !ok || !parses || out.contains("ohdsi") {
                wrong.push(format!("{target:?}: {out}"));
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    }
}
