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
//! - `TRUE` / `FALSE` are parked as [`TRUE_PARKED`] / [`FALSE_PARKED`] the same way when the
//!   target has boolean literals ([`has_boolean_literals`]), so they are not turned into
//!   T-SQL's `1` / `0`: SqlRender passes them through, and PostgreSQL rejects an integer for a
//!   `BOOLEAN` column. The other targets keep T-SQL's `1` / `0` (and `(1 = 1)` / `(1 = 0)` as
//!   a condition). Where literals are parked, `x IS [NOT] TRUE` / `FALSE` is parked too
//!   (T-SQL's transform makes it `x = 1`), and a lateral join's `ON TRUE` is left for
//!   T-SQL's lateral-to-`APPLY` rewrite to drop;
//! - [`keep_native_strftime`] keeps a written `STRFTIME(…)` call as it is: T-SQL has no
//!   `STRFTIME`, so it is the target's own (SQLite's `strftime(fmt, value)`), which SqlRender
//!   passes through, while polyglot reads it in DuckDB's `(value, fmt)` order and swaps it for
//!   SQLite.
//!
//! For SQL without `@name` columns, `BOOLEAN` types, `TRUE` / `FALSE` or `STRFTIME` calls and
//! with an empty pipeline this is exactly the built-in tsql source step, which the
//! `empty_pipeline_matches_polyglot_transpile` test pins.
//!
//! ## Write dialects
//!
//! polyglot runs the *target* dialect's `preprocess` + per-node transform after its
//! cross-dialect normalisation, then generates. A write dialect based on a built-in dialect
//! (the engine profile's `base`) with `preprocess_fn` = OHDSI pre-target pipeline, built-in target
//! transform, then the OHDSI target pipeline, and `transform_fn` = identity therefore sees
//! exactly the tree the generator will print. Its generator settings differ from the built-in
//! ones only where SqlRender's spelling is equally valid on the target (see
//! [`writer_settings`]).

use super::engines::{target_sides, ENGINES};
use super::profile::{IMPALA_WRITER, IRIS_WRITER, NETEZZA_WRITER};
use super::Side;
use crate::TargetDialect;
use polyglot_sql::expressions::{
    BinaryOp, BooleanLiteral, DataType, IsTrueFalse, Join, JoinKind, Literal, Parameter,
    ParameterStyle, Var,
};
use polyglot_sql::generator::{GeneratorConfig, NormalizeFunctions};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{CustomDialectBuilder, Dialect, DialectType, Expression};
use std::sync::OnceLock;

pub(super) const NAME: &str = "ohdsi";

/// Whether `name` is one of the dialects this module registers with polyglot.
pub(super) fn is_internal(name: &str) -> bool {
    std::iter::once(NAME)
        .chain(target_sides().map(|s| s.writer))
        .any(|n| n.eq_ignore_ascii_case(name))
}

/// Registers the OHDSI dialects once per process. A failed registration (e.g. a name is
/// already taken in this process) is reported on every call instead of panicking.
pub(super) fn ensure_registered() -> polyglot_sql::Result<()> {
    static REGISTERED: OnceLock<Result<(), String>> = OnceLock::new();
    REGISTERED
        .get_or_init(|| {
            register_reader()?;
            ENGINES
                .iter()
                .filter_map(|p| p.target.map(|s| (s.writer, p.base)))
                .try_for_each(|(writer, base)| register_writer(writer, base))
        })
        .clone()
        .map_err(polyglot_sql::Error::Internal)
}

fn register_reader() -> Result<(), String> {
    CustomDialectBuilder::new(NAME)
        .based_on(DialectType::TSQL)
        .preprocess_fn(|expr| {
            let expr = super::run_active(Side::Source, expr)?;
            let literals = super::active_target().is_some_and(has_boolean_literals);
            let expr = park(expr, literals)?;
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
/// [`protect_params`], [`keep_native_strftime`], [`park_boolean`] and, if `literals`,
/// [`park_literal`] (each changes a kind of node the others leave alone, so their order does
/// not matter).
fn park(expr: Expression, literals: bool) -> polyglot_sql::Result<Expression> {
    transform_all(expr, &|e| {
        let e = each_type(keep_native_strftime(protect_params(e)), &park_boolean);
        Ok(if literals { park_literal(e) } else { e })
    })
}

/// The step after T-SQL's transform: what [`park`] parked is restored.
fn unpark(expr: Expression) -> polyglot_sql::Result<Expression> {
    transform_all(expr, &|e| Ok(unpark_literal(each_type(e, &unpark_boolean))))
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

/// Whether `target` has the boolean literals `TRUE` / `FALSE`, so they reach it as written:
/// not the SQL Server family (no boolean type), Oracle (none in SQL before 23ai) or IRIS
/// (booleans are `1` / `0`), which keep T-SQL's `1` / `0`.
fn has_boolean_literals(target: TargetDialect) -> bool {
    !matches!(
        target,
        TargetDialect::SqlServer
            | TargetDialect::Pdw
            | TargetDialect::Synapse
            | TargetDialect::Oracle
            | TargetDialect::Iris
    )
}

/// The names `TRUE` and `FALSE` are parked as (a bare word) while T-SQL's transform runs,
/// which turns `TRUE` / `FALSE` into `1` / `0` and leaves words alone. No SQL parses to these
/// names; they are markers like the passes' (listed in `transforms::MARKERS`).
pub(super) const TRUE_PARKED: &str = "ohdsi:parked-true";
pub(super) const FALSE_PARKED: &str = "ohdsi:parked-false";
/// The right side `x IS NOT TRUE` / `x IS NOT FALSE` is parked with (as `x IS <word>`; `x IS
/// TRUE` / `x IS FALSE` use [`TRUE_PARKED`] / [`FALSE_PARKED`]). Markers too.
pub(super) const NOT_TRUE_PARKED: &str = "ohdsi:parked-not-true";
pub(super) const NOT_FALSE_PARKED: &str = "ohdsi:parked-not-false";

/// The name polyglot's T-SQL transform gives a bare value it cannot name (a parked word
/// among them) when it names the columns of a derived table or CTE.
const UNNAMED_COLUMN: &str = "_col_0";

fn word(name: &str) -> Expression {
    Expression::Var(Box::new(Var {
        this: name.to_string(),
    }))
}

/// A literal parked as its word, and a boolean test as `x IS <word>`: T-SQL's transform turns
/// `x IS [NOT] TRUE` / `FALSE` into comparisons with `1` / `0` (`b = 1`), which PostgreSQL
/// rejects for a `BOOLEAN` column, and leaves `IS` alone. A lateral join's `ON TRUE` is not
/// parked (see [`keep_lateral_on_true`]).
fn park_literal(e: Expression) -> Expression {
    match e {
        Expression::Boolean(b) => word(if b.value { TRUE_PARKED } else { FALSE_PARKED }),
        Expression::IsTrue(t) => parked_test(*t, true),
        Expression::IsFalse(t) => parked_test(*t, false),
        Expression::Select(mut s) => {
            s.joins.iter_mut().for_each(keep_lateral_on_true);
            Expression::Select(s)
        }
        other => other,
    }
}

fn parked_test(t: IsTrueFalse, value: bool) -> Expression {
    let name = match (value, t.not) {
        (true, false) => TRUE_PARKED,
        (false, false) => FALSE_PARKED,
        (true, true) => NOT_TRUE_PARKED,
        (false, true) => NOT_FALSE_PARKED,
    };
    Expression::Is(Box::new(BinaryOp::new(t.this, word(name))))
}

/// The comment a lateral join whose `ON TRUE` [`keep_lateral_on_true`] kept carries through
/// T-SQL's transform. A marker (listed in `transforms::MARKERS`).
pub(super) const LATERAL_ON_TRUE: &str = "ohdsi:lateral-on-true";

/// A lateral join's `ON TRUE` (already parked: the walk is bottom-up) is `TRUE` again, so
/// T-SQL's lateral-to-`APPLY` rewrite recognises it as always true and drops it, as before
/// literals were parked, instead of moving it into a `(SELECT * FROM (…) WHERE TRUE)` around
/// the joined subquery. The joins are those that rewrite takes (polyglot's
/// `lateral_apply_kind`). The join is marked ([`LATERAL_ON_TRUE`]) so that [`unpark_on_true`]
/// gives the `APPLY` it becomes its `ON TRUE` back: PostgreSQL's own transform of `APPLY`
/// already adds `ON TRUE`, but DuckDB and the other generic targets write it as `JOIN LATERAL`
/// without a condition, which DuckDB rejects.
fn keep_lateral_on_true(join: &mut Join) {
    fn lateral(e: &Expression) -> bool {
        match e {
            Expression::Subquery(s) => s.lateral,
            Expression::Lateral(_) => true,
            Expression::Alias(a) => lateral(&a.this),
            _ => false,
        }
    }
    fn parked_true(e: &Expression) -> bool {
        match e {
            Expression::Var(v) => v.this == TRUE_PARKED,
            Expression::Paren(p) => parked_true(&p.this),
            _ => false,
        }
    }
    let applies = join.using.is_empty()
        && match join.kind {
            JoinKind::Lateral | JoinKind::LeftLateral => true,
            JoinKind::Cross | JoinKind::Inner | JoinKind::Implicit | JoinKind::Left => {
                lateral(&join.this)
            }
            _ => false,
        };
    if applies && join.on.as_ref().is_some_and(parked_true) {
        join.on = Some(Expression::Boolean(BooleanLiteral { value: true }));
        join.comments.push(LATERAL_ON_TRUE.to_string());
    }
}

/// A join [`keep_lateral_on_true`] marked gets `ON TRUE` again, without the mark.
fn unpark_on_true(join: &mut Join) {
    if let Some(i) = join.comments.iter().position(|c| c == LATERAL_ON_TRUE) {
        join.comments.remove(i);
        join.on = Some(Expression::Boolean(BooleanLiteral { value: true }));
    }
}

/// A parked literal or boolean test restored. The walk is bottom-up: a literal is already
/// restored when the node above it is reached.
///
/// - T-SQL's transform makes a condition of a word it finds as one (`WHERE TRUE`, `CASE WHEN
///   FALSE …`) by comparing it with `0`; `TRUE <> 0` is `TRUE` (and `FALSE <> 0` is `FALSE`),
///   so that comparison goes again.
/// - A lateral join [`keep_lateral_on_true`] marked gets its `ON TRUE` back.
/// - It names a bare word selected in a derived table or CTE [`UNNAMED_COLUMN`], two of them
///   alike; such a literal gets the name it had before literals were parked, `"1"` / `"0"`
///   (from the `1` / `0` the literal was). polyglot's name is written without `AS`, so a
///   literal written `AS [_col_0]` keeps it.
fn unpark_literal(e: Expression) -> Expression {
    match e {
        Expression::Var(v) if v.this == TRUE_PARKED || v.this == FALSE_PARKED => {
            Expression::Boolean(BooleanLiteral {
                value: v.this == TRUE_PARKED,
            })
        }
        Expression::Neq(op)
            if matches!(op.left, Expression::Boolean(_))
                && matches!(&op.right, Expression::Literal(l)
                    if matches!(l.as_ref(), Literal::Number(n) if n == "0")) =>
        {
            op.left
        }
        Expression::Is(op) => match restored_test(&op.right) {
            Some((value, not)) => {
                let t = Box::new(IsTrueFalse { this: op.left, not });
                if value {
                    Expression::IsTrue(t)
                } else {
                    Expression::IsFalse(t)
                }
            }
            None => Expression::Is(op),
        },
        Expression::Select(mut s) => {
            s.joins.iter_mut().for_each(unpark_on_true);
            Expression::Select(s)
        }
        Expression::Alias(mut a)
            if a.alias.quoted
                && !a.alias_explicit_as
                && a.alias.name == UNNAMED_COLUMN
                && matches!(a.this, Expression::Boolean(_)) =>
        {
            let value = matches!(a.this, Expression::Boolean(BooleanLiteral { value: true }));
            a.alias.name = if value { "1" } else { "0" }.to_string();
            Expression::Alias(a)
        }
        other => other,
    }
}

/// The test (`TRUE` or `FALSE`, negated) a parked boolean test's right side stands for: a
/// restored literal or a negated test's word.
fn restored_test(right: &Expression) -> Option<(bool, bool)> {
    match right {
        Expression::Boolean(b) => Some((b.value, false)),
        Expression::Var(v) if v.this == NOT_TRUE_PARKED => Some((true, true)),
        Expression::Var(v) if v.this == NOT_FALSE_PARKED => Some((false, true)),
        _ => None,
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
        use crate::ast::engines::target_side;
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
        // As a condition too (T-SQL's transform would compare it with `0`).
        assert_eq!(
            pg("SELECT a FROM t WHERE TRUE AND NOT FALSE"),
            "SELECT a FROM t WHERE TRUE AND NOT FALSE"
        );
        assert_eq!(
            pg("SELECT CASE WHEN FALSE THEN 1 ELSE 0 END FROM t"),
            "SELECT CASE WHEN FALSE THEN 1 ELSE 0 END FROM t"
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
            let parses = polyglot_sql::parse_by_name(&out, target_side(*target).plain).is_ok();
            if !ok || !parses || out.contains("ohdsi") {
                wrong.push(format!("{target:?}: {out}"));
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    }

    /// `JOIN LATERAL … ON TRUE` keeps the shape it had before `TRUE` was parked: T-SQL's
    /// lateral-to-`APPLY` rewrite recognises the always-true condition and drops it, so the
    /// subquery is not wrapped as `(SELECT * FROM (…) WHERE TRUE)`.
    #[test]
    fn lateral_join_on_true() {
        let inner = "(SELECT u.b FROM u WHERE u.id = t.id)";
        let join = format!("SELECT t.a, x.b FROM t JOIN LATERAL {inner} x ON TRUE");
        let left = format!("SELECT t.a, x.b FROM t LEFT JOIN LATERAL {inner} x ON TRUE");
        let want_join = format!("SELECT t.a, x.b FROM t INNER JOIN LATERAL {inner} AS x ON TRUE");
        let want_left = format!("SELECT t.a, x.b FROM t LEFT JOIN LATERAL {inner} AS x ON TRUE");
        assert_eq!(pg(&join), want_join);
        assert_eq!(pg(&left), want_left);
        assert_eq!(duck(&join), want_join);
        assert_eq!(duck(&left), want_left);
    }

    /// A bare `TRUE` / `FALSE` selected in a derived table or CTE gets the name T-SQL's
    /// transform gave it before literals were parked (`"1"` / `"0"`, from the `1` / `0` it
    /// was), so two of them are not both named `_col_0`.
    #[test]
    fn derived_table_boolean_columns_keep_their_names() {
        use crate::TargetDialect as T;
        let mut wrong = Vec::new();
        for target in [T::PostgreSql, T::DuckDb, T::Sqlite] {
            for (sql, want) in [
                (
                    "SELECT * FROM (SELECT TRUE) s",
                    "SELECT * FROM (SELECT TRUE AS \"1\") AS s",
                ),
                (
                    "SELECT * FROM (SELECT TRUE, FALSE) s",
                    "SELECT * FROM (SELECT TRUE AS \"1\", FALSE AS \"0\") AS s",
                ),
                // Written with `AS`: kept.
                (
                    "SELECT * FROM (SELECT TRUE AS [_col_0]) s",
                    "SELECT * FROM (SELECT TRUE AS \"_col_0\") AS s",
                ),
                (
                    "WITH c AS (SELECT FALSE) SELECT * FROM c",
                    "WITH c AS (SELECT FALSE AS \"0\") SELECT * FROM c",
                ),
            ] {
                let got = tr(sql, target);
                if got != want {
                    wrong.push(format!("{target:?}: {sql}\n  want {want}\n  got  {got}"));
                }
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    }

    /// `IS [NOT] TRUE` / `IS [NOT] FALSE` stay boolean tests on the targets with boolean
    /// literals (SqlRender passes them through; T-SQL's `b = 1` fails on PostgreSQL for a
    /// `BOOLEAN` column). The SQL Server family, Oracle and IRIS keep T-SQL's comparisons with
    /// `1` / `0`. Every output is free of markers and parses as the target's SQL.
    #[test]
    fn boolean_tests_are_kept() {
        use crate::ast::engines::target_side;
        use crate::TargetDialect as T;
        let sql =
            "SELECT a FROM t WHERE b IS TRUE AND c IS NOT TRUE OR d IS FALSE OR e IS NOT FALSE";
        assert_eq!(pg(sql), sql);
        assert_eq!(duck(sql), sql);
        assert_eq!(
            pg("SELECT CASE WHEN (a > 1) IS NOT TRUE THEN 1 END FROM t"),
            "SELECT CASE WHEN (a > 1) IS NOT TRUE THEN 1 END FROM t"
        );
        let mut wrong = Vec::new();
        for target in crate::supported_dialects() {
            let out = tr(sql, *target);
            let upper = out.to_ascii_uppercase();
            let keeps_numbers = matches!(
                target,
                T::SqlServer | T::Pdw | T::Synapse | T::Oracle | T::Iris
            );
            let ok = if keeps_numbers {
                upper.contains("B = 1") && !upper.contains("IS TRUE")
            } else {
                // Redshift writes `x IS NOT FALSE` as `NOT x IS FALSE`.
                [
                    &["B IS TRUE"][..],
                    &["C IS NOT TRUE", "NOT C IS TRUE"],
                    &["D IS FALSE"],
                    &["E IS NOT FALSE", "NOT E IS FALSE"],
                ]
                .iter()
                .all(|ps| ps.iter().any(|p| upper.contains(p)))
            };
            let parses = polyglot_sql::parse_by_name(&out, target_side(*target).plain).is_ok();
            if !ok || !parses || out.contains("ohdsi") {
                wrong.push(format!("{target:?}: {out}"));
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    }

    /// The places `TRUE` / `FALSE` can stand (a condition in `WHERE`, `CASE WHEN`, `HAVING`
    /// and `JOIN … ON`, a selected value, under `NOT`) on every target: the target's boolean
    /// literal where it has one, T-SQL's `1 = 1` / `1` elsewhere; free of markers and of the
    /// `<> 0` T-SQL's transform adds to a non-boolean condition, and parsed as the target's
    /// SQL.
    #[test]
    fn boolean_literal_forms_on_every_target() {
        use crate::ast::engines::target_side;
        use crate::TargetDialect as T;
        let forms = [
            "SELECT a FROM t WHERE TRUE",
            "SELECT CASE WHEN TRUE THEN 1 ELSE 0 END AS c FROM t",
            "SELECT COUNT(*) AS n FROM t HAVING TRUE",
            "SELECT t.a FROM t JOIN u ON TRUE",
            "SELECT TRUE AS b FROM t",
            "SELECT a FROM t WHERE NOT TRUE",
        ];
        let mut wrong = Vec::new();
        for target in crate::supported_dialects() {
            let keeps_numbers = matches!(
                target,
                T::SqlServer | T::Pdw | T::Synapse | T::Oracle | T::Iris
            );
            for sql in forms {
                let out = tr(sql, *target);
                let upper = out.to_ascii_uppercase();
                let literal = if keeps_numbers {
                    !upper.contains("TRUE") && (upper.contains("1 = 1") || upper.contains("1 AS B"))
                } else {
                    upper.contains("TRUE") && !upper.contains("1 = 1")
                };
                let parses = polyglot_sql::parse_by_name(&out, target_side(*target).plain).is_ok();
                if !literal || !parses || out.contains("ohdsi") || out.contains("<> 0") {
                    wrong.push(format!("{target:?}: {sql}\n  got {out}"));
                }
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    }
}
