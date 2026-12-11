//! T-SQL functions without a direct equivalent (source side), spelled as SqlRender spells
//! them. polyglot's own rewrites already cover `ISNULL` → `COALESCE`, `RAND()` → `RANDOM()`,
//! `HASHBYTES('MD5', x)` → `MD5(x)`, `LEN` and `CHARINDEX`.
//!
//! | T-SQL | DuckDB | PostgreSQL |
//! |---|---|---|
//! | `GETDATE()` | `CURRENT_DATE` | same |
//! | `IIF(c, a, b)` | `CASE WHEN c THEN a ELSE b END` | same |
//! | `NEWID()` | `uuid()` | `MD5(CAST(RANDOM() AS TEXT) \|\| CAST(CLOCK_TIMESTAMP() AS TEXT))` |
//! | `ISNUMERIC(a)` | `CASE WHEN (CAST(a AS VARCHAR) ~ '<number regex>') THEN 1 ELSE 0 END` | same |
//! | `LOG(n, b)` | `(LN(CAST((n) AS REAL))/LN(CAST((b) AS REAL)))` | `LOG(CAST((b) AS NUMERIC),CAST((n) AS NUMERIC))` |
//! | `LOG(n)` | `LN(CAST((n) AS REAL))` | same |
//! | `LOG10(n)` | `LOG(n)` | `LOG(10,CAST((n) AS NUMERIC))` |
//! | `CEILING(n)` | `CEILING(n)` | same |
//! | `STDEV(a)` / `VAR(a)` / `COUNT_BIG(a)` | `STDDEV(a)` / `VARIANCE(a)` / `COUNT(a)` (`DISTINCT` kept) | same |
//! | `SQUARE(a)` | `((a) * (a))` | same |
//! | `DATETIMEFROMPARTS(y, m, d, h, mi, s, ms)` | polyglot's `MAKE_TIMESTAMP(…)` | `TO_DATE(TO_CHAR(y, '0000') \|\| '-' \|\| … , 'YYYY-MM-DD HH24:MI:SS')` |
//!
//! On DuckDB, SqlRender's `DATETIMEFROMPARTS` pattern casts a `Y-M-D-H-M-S` string to `DATE`;
//! polyglot's `MAKE_TIMESTAMP` is kept instead (it is the same value with its time of day).
//!
//! polyglot prints its regex-match node as `~` on PostgreSQL and as `REGEXP_MATCHES(…)` on
//! DuckDB; with the anchored pattern both mean the same as DuckDB's `~` (a full match).

use super::build::{
    call_args, cast, div, mul, named_type, paren, pin_to_target, real, string, target_func,
};
use super::concat::concatenation;
use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use polyglot_sql::expressions::{Case, DPipe, RegexpFunc};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::Expression;

/// SqlRender's `ISNUMERIC` pattern: an optionally signed decimal number.
const NUMERIC_PATTERN: &str = r"^[\-\+]?([0-9]+\.?[0-9]*|\.[0-9]+)$";

/// The type SqlRender casts `ROUND(a, b)`'s value to on `target` (its per-target
/// `ROUND(@a,@b)` rule), so ROUND rounds decimals, not floats. `None`: no cast.
pub(crate) fn round_cast_type(target: TargetDialect) -> Option<&'static str> {
    use TargetDialect as T;
    match target {
        T::PostgreSql | T::DuckDb | T::TrexDb | T::Netezza => Some("NUMERIC"),
        T::Redshift => Some("FLOAT"),
        T::Impala | T::Hive | T::Spark => Some("DOUBLE"),
        T::Sqlite | T::SqliteExtended => Some("REAL"),
        T::SqlServer | T::Oracle | T::Pdw | T::BigQuery | T::Snowflake | T::Synapse | T::Iris => {
            None
        }
    }
}

pub(crate) fn rewrite(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let t = ctx.target;
    let duck = matches!(t, TargetDialect::DuckDb | TargetDialect::TrexDb);
    // Redshift: `ISNUMERIC` and `DATETIMEFROMPARTS` are `redshift::rewrite`'s.
    let redshift = t == TargetDialect::Redshift;
    let call = |name: &str, args: Vec<Expression>| target_func(t, name, args);
    transform_all(e, &|n| {
        Ok(match n {
            Expression::IfFunc(f) => case(f.condition, f.true_value, f.false_value),
            Expression::Function(mut f)
                if f.name.eq_ignore_ascii_case("ROUND") && f.args.len() == 2 =>
            {
                if let Some(ty) = round_cast_type(t) {
                    let a = f.args.remove(0);
                    f.args.insert(0, cast(a, named_type(ty)));
                }
                Expression::Function(f)
            }
            Expression::Ceil(c) if c.decimals.is_none() && c.to.is_none() => {
                call("CEILING", vec![c.this])
            }
            // T-SQL `LOG(n)` is the natural log; polyglot parses it as `Ln`.
            Expression::Ln(l) => call("LN", vec![cast(paren(l.this), real())]),
            Expression::Log(l) => match l.base {
                Some(base) if duck || redshift => paren(div(
                    call("LN", vec![cast(paren(l.this), real())]),
                    call("LN", vec![cast(paren(base), real())]),
                )),
                Some(base) => call(
                    "LOG",
                    vec![
                        cast(paren(base), named_type("NUMERIC")),
                        cast(paren(l.this), named_type("NUMERIC")),
                    ],
                ),
                None => call("LN", vec![cast(paren(l.this), real())]),
            },
            n if call_args(&n, "GETDATE", 0).is_some() => {
                // A plain `CurrentDate` node would become `CAST(CURRENT_TIMESTAMP AS DATE)` in
                // polyglot's T-SQL normalisation.
                let mut f = call("CURRENT_DATE", vec![]);
                if let Expression::Function(f) = &mut f {
                    f.no_parens = true;
                }
                f
            }
            n if call_args(&n, "NEWID", 0).is_some() => {
                if duck {
                    call("uuid", vec![])
                } else if redshift {
                    // As SqlRender writes it; polyglot prints every cast as `CAST`.
                    Expression::Raw(polyglot_sql::expressions::Raw {
                        sql: "MD5(RANDOM()::TEXT || GETDATE()::TEXT)".to_string(),
                    })
                } else {
                    // SqlRender writes `RANDOM()::TEXT`; polyglot prints every cast as CAST.
                    let text = |e: Expression| cast(e, named_type("TEXT"));
                    call(
                        "MD5",
                        vec![Expression::DPipe(Box::new(DPipe {
                            this: Box::new(text(call("RANDOM", vec![]))),
                            expression: Box::new(text(call("CLOCK_TIMESTAMP", vec![]))),
                            safe: None,
                        }))],
                    )
                }
            }
            n if !redshift && call_args(&n, "ISNUMERIC", 1).is_some() => {
                let a = call_args(&n, "ISNUMERIC", 1).unwrap()[0].clone();
                let matches = Expression::RegexpLike(Box::new(RegexpFunc {
                    options: None,
                    this: cast(a, named_type("VARCHAR")),
                    pattern: string(NUMERIC_PATTERN),
                    flags: None,
                }));
                case(
                    paren(matches),
                    Expression::number(1),
                    Some(Expression::number(0)),
                )
            }
            Expression::Function(mut f)
                if f.args.len() == 1
                    && (f.name.eq_ignore_ascii_case("STDEV")
                        || f.name.eq_ignore_ascii_case("VAR")
                        || f.name.eq_ignore_ascii_case("COUNT_BIG")) =>
            {
                f.name = if f.name.eq_ignore_ascii_case("STDEV") {
                    "STDDEV"
                } else if f.name.eq_ignore_ascii_case("VAR") {
                    "VARIANCE"
                } else {
                    "COUNT"
                }
                .to_string();
                // Renamed in place, so `DISTINCT` stays (polyglot's `COUNT_BIG` → `COUNT` builds
                // a new call without it). Pinned: polyglot's T-SQL transform would rename
                // `STDDEV` back to `STDEV`.
                pin_to_target(&mut f, t);
                Expression::Function(f)
            }
            n if call_args(&n, "SQUARE", 1).is_some() => {
                let a = call_args(&n, "SQUARE", 1).unwrap()[0].clone();
                paren(mul(paren(a.clone()), paren(a)))
            }
            n if !duck && !redshift && call_args(&n, "DATETIMEFROMPARTS", 7).is_some() => {
                let args = call_args(&n, "DATETIMEFROMPARTS", 7).unwrap();
                datetime_from_parts(t, args)
            }
            n if call_args(&n, "LOG10", 1).is_some() => {
                let a = call_args(&n, "LOG10", 1).unwrap()[0].clone();
                if duck {
                    call("LOG", vec![a])
                } else if redshift {
                    call("LOG", vec![cast(paren(a), real())])
                } else {
                    call(
                        "LOG",
                        vec![
                            Expression::number(10),
                            cast(paren(a), named_type("NUMERIC")),
                        ],
                    )
                }
            }
            other => other,
        })
    })
}

/// PostgreSQL `DATETIMEFROMPARTS(y, m, d, h, mi, s, ms)`, as SqlRender writes it (the
/// milliseconds are dropped).
fn datetime_from_parts(t: TargetDialect, args: &[Expression]) -> Expression {
    let to_char =
        |e: &Expression, fmt: &str| target_func(t, "TO_CHAR", vec![e.clone(), string(fmt)]);
    let mut text = to_char(&args[0], "0000");
    for (sep, arg) in [("-", 1), ("-", 2), (" ", 3), (":", 4), (":", 5)] {
        text = concatenation(text, string(sep));
        text = concatenation(text, to_char(&args[arg], "00"));
    }
    target_func(t, "TO_DATE", vec![text, string("YYYY-MM-DD HH24:MI:SS")])
}

pub(super) fn case(when: Expression, then: Expression, else_: Option<Expression>) -> Expression {
    Expression::Case(Box::new(Case {
        operand: None,
        whens: vec![(when, then)],
        else_,
        comments: Vec::new(),
        inferred_type: None,
    }))
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::{duck, pg};
    use crate::ast::TransformCtx;
    use crate::dialect::TargetDialect;
    use polyglot_sql::expressions::DataType;
    use polyglot_sql::Expression;

    /// The type `functions::rewrite` casts ROUND's value to on `target`, if any.
    fn round_cast_on(target: TargetDialect) -> Option<String> {
        let ctx = TransformCtx {
            session_id: "abcdefgh".into(),
            temp_prefix: String::new(),
            target,
            statement: String::new(),
            hints: Vec::new(),
            terminated: false,
            fragment: false,
        };
        let mut parsed = crate::ast::parse("SELECT ROUND(a, 2)", "tsql").unwrap();
        let Expression::Select(s) = super::rewrite(parsed.remove(0), &ctx).unwrap() else {
            panic!("not a select");
        };
        let Expression::Function(f) = &s.expressions[0] else {
            panic!("not a call: {:?}", s.expressions[0]);
        };
        match &f.args[0] {
            Expression::Cast(c) => match &c.to {
                DataType::Custom { name } => Some(name.clone()),
                other => panic!("unpinned cast type {other:?}"),
            },
            _ => None,
        }
    }

    #[test]
    fn round_cast_type_follows_target() {
        // SqlRender's per-target ROUND(@a,@b) rule (replacementPatterns.csv).
        assert_eq!(
            round_cast_on(TargetDialect::PostgreSql).as_deref(),
            Some("NUMERIC")
        );
        assert_eq!(
            round_cast_on(TargetDialect::Redshift).as_deref(),
            Some("FLOAT")
        );
        assert_eq!(round_cast_on(TargetDialect::SqlServer), None);
        for (t, ty) in [
            (TargetDialect::DuckDb, Some("NUMERIC")),
            (TargetDialect::TrexDb, Some("NUMERIC")),
            (TargetDialect::Netezza, Some("NUMERIC")),
            (TargetDialect::Impala, Some("DOUBLE")),
            (TargetDialect::Hive, Some("DOUBLE")),
            (TargetDialect::Spark, Some("DOUBLE")),
            (TargetDialect::Sqlite, Some("REAL")),
            (TargetDialect::SqliteExtended, Some("REAL")),
            (TargetDialect::Oracle, None),
            (TargetDialect::Snowflake, None),
            (TargetDialect::BigQuery, None),
            (TargetDialect::Pdw, None),
            (TargetDialect::Synapse, None),
            (TargetDialect::Iris, None),
        ] {
            assert_eq!(super::round_cast_type(t), ty, "{}", t.name());
        }
    }

    #[test]
    fn round_casts_to_numeric() {
        assert_eq!(
            duck("SELECT ROUND(a, 2)"),
            "SELECT ROUND(CAST(a AS NUMERIC), 2)"
        );
        assert_eq!(
            pg("SELECT ROUND(a, 2)"),
            "SELECT ROUND(CAST(a AS NUMERIC), 2)"
        );
    }

    #[test]
    fn getdate_is_current_date() {
        assert_eq!(duck("GETDATE()"), "CURRENT_DATE");
        assert_eq!(pg("SELECT GETDATE()"), "SELECT CURRENT_DATE");
    }

    #[test]
    fn isnull_is_coalesce() {
        assert_eq!(duck("ISNULL(b, 0)"), "COALESCE(b, 0)");
        assert_eq!(pg("ISNULL(b, 0)"), "COALESCE(b, 0)");
    }

    #[test]
    fn iif_is_case() {
        assert_eq!(
            duck("SELECT IIF(a>b, 1, b) AS max_val FROM t"),
            "SELECT CASE WHEN a > b THEN 1 ELSE b END AS max_val FROM t"
        );
        assert_eq!(
            pg("SELECT IIF(a>b, 1, b) AS max_val FROM t"),
            "SELECT CASE WHEN a > b THEN 1 ELSE b END AS max_val FROM t"
        );
    }

    #[test]
    fn newid() {
        assert_eq!(duck("SELECT NEWID()"), "SELECT uuid()");
        assert_eq!(
            pg("SELECT NEWID()"),
            "SELECT MD5(CAST(RANDOM() AS TEXT) || CAST(CLOCK_TIMESTAMP() AS TEXT))"
        );
    }

    #[test]
    fn isnumeric_is_regex_case() {
        assert_eq!(
            pg("SELECT a FROM t WHERE ISNUMERIC(a) = 1"),
            r"SELECT a FROM t WHERE CASE WHEN (CAST(a AS VARCHAR) ~ '^[\-\+]?([0-9]+\.?[0-9]*|\.[0-9]+)$') THEN 1 ELSE 0 END = 1"
        );
        assert_eq!(
            duck("SELECT a FROM t WHERE ISNUMERIC(a) = 0"),
            r"SELECT a FROM t WHERE CASE WHEN (REGEXP_MATCHES(CAST(a AS VARCHAR), '^[\-\+]?([0-9]+\.?[0-9]*|\.[0-9]+)$')) THEN 1 ELSE 0 END = 0"
        );
    }

    #[test]
    fn log_with_base() {
        assert_eq!(
            duck("SELECT LOG(number, base) FROM t"),
            "SELECT (LN(CAST((number) AS REAL)) / LN(CAST((base) AS REAL))) FROM t"
        );
        assert_eq!(
            pg("SELECT LOG(number, base) FROM t"),
            "SELECT LOG(CAST((base) AS NUMERIC), CAST((number) AS NUMERIC)) FROM t"
        );
    }

    #[test]
    fn log_natural_and_log10() {
        assert_eq!(
            pg("SELECT LOG(n) FROM t"),
            "SELECT LN(CAST((n) AS REAL)) FROM t"
        );
        assert_eq!(
            duck("SELECT LOG(n) FROM t"),
            "SELECT LN(CAST((n) AS REAL)) FROM t"
        );
        assert_eq!(
            pg("SELECT LOG10(n) FROM t"),
            "SELECT LOG(10, CAST((n) AS NUMERIC)) FROM t"
        );
        assert_eq!(duck("SELECT LOG10(n) FROM t"), "SELECT LOG(n) FROM t");
    }

    #[test]
    fn ceiling_keeps_its_name() {
        assert_eq!(duck("SELECT CEILING(0.1)"), "SELECT CEILING(0.1)");
        assert_eq!(pg("SELECT CEILING(a)"), "SELECT CEILING(a)");
    }

    #[test]
    fn stdev_and_var() {
        for f in [duck, pg] {
            assert_eq!(
                f("SELECT STDEV(a), VAR(b), STDEV(DISTINCT c) FROM t"),
                "SELECT STDDEV(a), VARIANCE(b), STDDEV(DISTINCT c) FROM t"
            );
            assert_eq!(
                f("SELECT STDEV(ISNULL(a, 0))"),
                "SELECT STDDEV(COALESCE(a, 0))"
            );
        }
    }

    #[test]
    fn square_is_a_product() {
        for f in [duck, pg] {
            assert_eq!(
                f("SELECT SQUARE(a + 1) FROM t"),
                "SELECT ((a + 1) * (a + 1)) FROM t"
            );
            assert_eq!(
                f("SELECT SQUARE(ISNULL(a, 0))"),
                "SELECT ((COALESCE(a, 0)) * (COALESCE(a, 0)))"
            );
        }
    }

    #[test]
    fn datetimefromparts() {
        assert_eq!(
            pg("SELECT DATETIMEFROMPARTS(y, m, d, h, mi, s, ms) FROM t"),
            "SELECT TO_DATE(TO_CHAR(y, '0000') || '-' || TO_CHAR(m, '00') || '-' || \
             TO_CHAR(d, '00') || ' ' || TO_CHAR(h, '00') || ':' || TO_CHAR(mi, '00') || ':' || \
             TO_CHAR(s, '00'), 'YYYY-MM-DD HH24:MI:SS') FROM t"
        );
        assert!(
            pg("SELECT DATETIMEFROMPARTS(ISNULL(y, 2000), m, d, h, mi, s, ms)")
                .contains("TO_CHAR(COALESCE(y, 2000), '0000')")
        );
        // DuckDB: polyglot's MAKE_TIMESTAMP keeps the time of day (SqlRender's pattern casts
        // a `Y-M-D-H-M-S` string to DATE).
        assert_eq!(
            duck("SELECT DATETIMEFROMPARTS(y, m, d, h, mi, s, ms) FROM t"),
            "SELECT MAKE_TIMESTAMP(y, m, d, h, mi, s + (ms / 1000.0)) FROM t"
        );
    }
}
