//! T-SQL functions without a direct equivalent (source side), spelled as SqlRender spells
//! them. polyglot's own rewrites already cover `ISNULL` → `COALESCE`, `RAND()` → `RANDOM()`,
//! `HASHBYTES('MD5', x)` → `MD5(x)`, `LEN`, `CHARINDEX` and `COUNT_BIG`.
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
//!
//! polyglot prints its regex-match node as `~` on PostgreSQL and as `REGEXP_MATCHES(…)` on
//! DuckDB; with the anchored pattern both mean the same as DuckDB's `~` (a full match).

use super::build::{call_args, cast, div, named_type, paren, real, string, target_func};
use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use polyglot_sql::dialects::transform_recursive;
use polyglot_sql::expressions::{Case, DPipe, RegexpFunc};
use polyglot_sql::Expression;

/// SqlRender's `ISNUMERIC` pattern: an optionally signed decimal number.
const NUMERIC_PATTERN: &str = r"^[\-\+]?([0-9]+\.?[0-9]*|\.[0-9]+)$";

pub(crate) fn rewrite(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let t = ctx.target;
    let duck = matches!(t, TargetDialect::DuckDb | TargetDialect::TrexDb);
    let call = |name: &str, args: Vec<Expression>| target_func(t, name, args);
    transform_recursive(e, &|n| {
        Ok(match n {
            Expression::IfFunc(f) => case(f.condition, f.true_value, f.false_value),
            Expression::Ceil(c) if c.decimals.is_none() && c.to.is_none() => {
                call("CEILING", vec![c.this])
            }
            // T-SQL `LOG(n)` is the natural log; polyglot parses it as `Ln`.
            Expression::Ln(l) => call("LN", vec![cast(paren(l.this), real())]),
            Expression::Log(l) => match l.base {
                Some(base) if duck => paren(div(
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
            n if call_args(&n, "ISNUMERIC", 1).is_some() => {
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
            n if call_args(&n, "LOG10", 1).is_some() => {
                let a = call_args(&n, "LOG10", 1).unwrap()[0].clone();
                if duck {
                    call("LOG", vec![a])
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

fn case(when: Expression, then: Expression, else_: Option<Expression>) -> Expression {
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
}
