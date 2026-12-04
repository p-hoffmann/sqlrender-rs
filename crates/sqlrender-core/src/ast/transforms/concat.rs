//! T-SQL string concatenation with `+` (source side).
//!
//! `a + b` becomes `a || b` when either operand is a string literal, a
//! `CAST(… AS [N]VARCHAR/[N]CHAR/TEXT …)`, or itself a converted concatenation (optionally in
//! parentheses). That is SqlRender's token rule `'x' +` / `+ 'x'` / `CAST(… AS varchar) +`,
//! applied to the parse tree, so `a + b + 'c'` is `a + b || 'c'` exactly as in SqlRender.
//!
//! The result is a `DPipe` node: polyglot's T-SQL normalisation turns a `Concat` node back
//! into `+`, but leaves `DPipe` alone, and DuckDB/PostgreSQL print it as `||`.

use crate::ast::TransformCtx;
use polyglot_sql::dialects::transform_recursive;
use polyglot_sql::expressions::{DPipe, DataType, Literal};
use polyglot_sql::Expression;

pub(crate) fn rewrite(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    transform_recursive(e, &|n| match n {
        Expression::Add(op) if is_stringy(&op.left) || is_stringy(&op.right) => {
            Ok(Expression::DPipe(Box::new(DPipe {
                this: Box::new(op.left),
                expression: Box::new(op.right),
                safe: None,
            })))
        }
        other => Ok(other),
    })
}

fn is_stringy(e: &Expression) -> bool {
    match e {
        Expression::Literal(l) => matches!(l.as_ref(), Literal::String(_)),
        Expression::Cast(c) => is_string_type(&c.to),
        Expression::DPipe(_) => true,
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
}
