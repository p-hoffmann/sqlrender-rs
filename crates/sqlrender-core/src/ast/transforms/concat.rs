//! T-SQL string concatenation with `+`.
//!
//! `a + b` is a concatenation when either operand is a string literal, a
//! `CAST(… AS [N]VARCHAR/[N]CHAR/TEXT …)`, or itself a concatenation (optionally in
//! parentheses). That is SqlRender's token rule `'x' +` / `+ 'x'` / `CAST(… AS varchar) +`,
//! applied to the parse tree, so `a + b + 'c'` is `a + b || 'c'` exactly as in SqlRender.
//!
//! Two halves, because the rule must see the T-SQL operands but the operands must still be
//! translated:
//! - [`mark`] (source side) decides on the T-SQL tree and tags each such `Add` with
//!   [`CONCAT_MARK`] in its `inferred_type`, metadata polyglot's passes carry along.
//! - [`rewrite`] (target side, after polyglot's rewrites) turns every tagged `Add` into `||`.
//!
//! A `||` node built on the source side would freeze its operands: polyglot's own T-SQL
//! transform (`transform_recursive`) does not descend into `DPipe`.

use crate::ast::TransformCtx;
use polyglot_sql::expressions::{BinaryOp, DPipe, DataType, Literal};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::Expression;

/// The `inferred_type` tag of an `Add` that is a string concatenation.
pub(super) const CONCAT_MARK: &str = "ohdsi:concat";

pub(crate) fn mark(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    transform_all(e, &|n| match n {
        Expression::Add(mut op) if is_stringy(&op.left) || is_stringy(&op.right) => {
            op.inferred_type = Some(DataType::Custom {
                name: CONCAT_MARK.to_string(),
            });
            Ok(Expression::Add(op))
        }
        other => Ok(other),
    })
}

/// Like every pass here it uses `transform_all`, which reaches every expression, including
/// ones the target dialect moved where `transform_recursive` does not look (such as a DuckDB
/// call's `ORDER BY`).
pub(crate) fn rewrite(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    transform_all(e, &|n| match n {
        Expression::Add(op) if is_marked(&op) => Ok(Expression::DPipe(Box::new(DPipe {
            this: Box::new(op.left),
            expression: Box::new(op.right),
            safe: None,
        }))),
        other => Ok(other),
    })
}

/// `l || r` built on the source side: a tagged `+` that [`rewrite`] turns into `||`, so the
/// operands are still translated in between.
pub(super) fn concatenation(l: Expression, r: Expression) -> Expression {
    let mut op = BinaryOp::new(l, r);
    op.inferred_type = Some(DataType::Custom {
        name: CONCAT_MARK.to_string(),
    });
    Expression::Add(Box::new(op))
}

/// Whether `e` is a `+` that [`mark`] tagged as a string concatenation.
pub(super) fn is_concatenation(e: &Expression) -> bool {
    matches!(e, Expression::Add(op) if is_marked(op))
}

fn is_marked(op: &BinaryOp) -> bool {
    matches!(&op.inferred_type, Some(DataType::Custom { name }) if name == CONCAT_MARK)
}

fn is_stringy(e: &Expression) -> bool {
    match e {
        Expression::Literal(l) => matches!(l.as_ref(), Literal::String(_)),
        Expression::Cast(c) => is_string_type(&c.to),
        Expression::Add(op) => is_marked(op),
        Expression::Paren(p) => is_stringy(&p.this),
        _ => false,
    }
}

fn is_string_type(t: &DataType) -> bool {
    match t {
        DataType::VarChar { .. }
        | DataType::Char { .. }
        | DataType::Text
        | DataType::TextWithLength { .. }
        | DataType::String { .. } => true,
        DataType::Custom { name } => {
            let upper = name.to_ascii_uppercase();
            ["VARCHAR", "NVARCHAR", "CHAR", "NCHAR", "TEXT", "NTEXT"]
                .iter()
                .any(|t| upper == *t || upper.starts_with(&format!("{t}(")))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::{duck, pg};

    #[test]
    fn plus_with_string_literal_becomes_pipes() {
        assert_eq!(duck("'x' + b"), "'x' || b");
        assert_eq!(duck("a + ';b'"), "a || ';b'");
        assert_eq!(pg("a + ';('"), "a || ';('");
        assert_eq!(duck("'x' + b('x' + b)"), "'x' || b('x' || b)");
    }

    #[test]
    fn plus_with_varchar_cast_becomes_pipes() {
        assert_eq!(
            pg("SELECT CAST(a AS VARCHAR) + b FROM t"),
            "SELECT CAST(a AS VARCHAR) || b FROM t"
        );
        assert_eq!(
            pg("SELECT a + CAST(b AS NVARCHAR(10)) FROM t"),
            "SELECT a || CAST(b AS VARCHAR(10)) FROM t"
        );
    }

    #[test]
    fn chained_concatenation_converts_every_plus() {
        assert_eq!(
            pg("SELECT 'a' + b + c + (d + 'e') + f FROM t"),
            "SELECT 'a' || b || c || (d || 'e') || f FROM t"
        );
    }

    #[test]
    fn numeric_plus_stays() {
        assert_eq!(
            pg("SELECT a + 1, a + b FROM t"),
            "SELECT a + 1, a + b FROM t"
        );
        assert_eq!(
            pg("SELECT a + b + 'c' FROM t"),
            "SELECT a + b || 'c' FROM t"
        );
    }

    #[test]
    fn operands_of_a_concatenation_are_still_translated() {
        for f in [super::super::test_util::duck, super::super::test_util::pg] {
            assert_eq!(
                f("SELECT 'a' + ISNULL(b, '') FROM t"),
                "SELECT 'a' || COALESCE(b, '') FROM t"
            );
            assert_eq!(
                f("SELECT 'a' + IIF(b > 1, 'x', 'y') FROM t"),
                "SELECT 'a' || CASE WHEN b > 1 THEN 'x' ELSE 'y' END FROM t"
            );
            assert_eq!(
                f("SELECT * FROM (SELECT 'a' + ISNULL(b, '') + 'c' AS d FROM t) x"),
                "SELECT * FROM (SELECT 'a' || COALESCE(b, '') || 'c' AS d FROM t) AS x"
            );
        }
        assert_eq!(
            pg("SELECT 'a' + DATEADD(day, 1, c) FROM t"),
            "SELECT 'a' || (c + 1 * INTERVAL '1 day') FROM t"
        );
        assert_eq!(
            duck("SELECT 'a' + DATEADD(day, 1, c) FROM t"),
            "SELECT 'a' || (c + TO_DAYS(CAST(1 AS INTEGER))) FROM t"
        );
        assert_eq!(
            pg("SELECT 'a' + LEN(b) FROM t"),
            "SELECT 'a' || LENGTH(b) FROM t"
        );
    }

    #[test]
    fn concatenation_inside_within_group() {
        assert_eq!(
            duck("SELECT STRING_AGG(a, ',') WITHIN GROUP (ORDER BY 'x' + b) FROM t"),
            "SELECT LISTAGG(a, ',' ORDER BY 'x' || b) FROM t"
        );
    }
}
