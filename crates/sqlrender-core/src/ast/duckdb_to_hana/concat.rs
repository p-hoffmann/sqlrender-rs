//! DuckDB's `concat(a, b, …)` (see "concat" in the module documentation).

use super::build::{cast, unary, unparen};
use super::params::MAX_TEXT_PARAM;
use super::scope::{Clause, Scope};
use super::text_guard::text_error;
use super::types::Class;
use super::{unsupported, Result};
use polyglot_sql::expressions::{BinaryOp, Case, DataType, Literal, VarArgFunc};
use polyglot_sql::Expression;

fn text_type() -> DataType {
    DataType::VarChar {
        length: None,
        parenthesized_length: false,
    }
}

fn string(s: &str) -> Expression {
    Expression::Literal(Box::new(Literal::String(s.to_string())))
}

impl Scope<'_, '_> {
    /// `concat(a, b, …)` of text and integers, `NULL`s skipped, for HANA:
    ///
    /// ```sql
    /// CASE WHEN LENGTH(COALESCE(a, '')) + LENGTH(COALESCE(b, '')) + … <= 5000
    ///   THEN COALESCE(a, '') || COALESCE(b, '') || …
    ///   ELSE CAST(CAST(CONCAT('x', COALESCE(a, '')) AS INTEGER) AS NVARCHAR(5000))
    /// END
    /// ```
    ///
    /// an integer argument written `CAST(i AS NVARCHAR(5000))`, a `NULL` literal left out. A
    /// `concat` argument is read as its arguments: never `NULL`, it is the same text.
    pub(super) fn concat(
        &self,
        args: Vec<Expression>,
        clause: Clause,
    ) -> Result<(Expression, Class)> {
        let mut parts = Vec::with_capacity(args.len());
        for arg in flatten(args) {
            let (e, class) = self.expr(arg, clause)?;
            let e = match class {
                Class::Null => continue,
                Class::Text => e,
                Class::Int(_) => cast(e, text_type()),
                c => return unsupported(format!("DuckDB concat of {c:?}")),
            };
            parts.push(Expression::Coalesce(Box::new(VarArgFunc {
                expressions: vec![e, string("")],
                original_name: None,
                inferred_type: None,
            })));
        }
        let Some(first) = parts.first().cloned() else {
            // Every argument a NULL literal: DuckDB's ''.
            return unsupported("DuckDB concat of NULL literals only");
        };
        let joined = parts
            .iter()
            .cloned()
            .reduce(|a, b| {
                Expression::DPipe(Box::new(polyglot_sql::expressions::DPipe {
                    this: Box::new(a),
                    expression: Box::new(b),
                    safe: None,
                }))
            })
            .expect("one part at least");
        let length = parts
            .into_iter()
            .map(|p| Expression::Length(unary(p)))
            .reduce(|a, b| Expression::Add(Box::new(BinaryOp::new(a, b))))
            .expect("one part at least");
        let fits = Expression::Lte(Box::new(BinaryOp::new(
            length,
            Expression::number(MAX_TEXT_PARAM as i64),
        )));
        // A HANA error, of a value: no constant to fold.
        let error = text_error(&first);
        Ok((
            Expression::Case(Box::new(Case {
                operand: None,
                whens: vec![(fits, joined)],
                else_: Some(error),
                comments: Vec::new(),
                inferred_type: None,
            })),
            Class::Text,
        ))
    }
}

/// `args` with every `concat(…)` among them replaced by its own arguments, at any depth.
fn flatten(args: Vec<Expression>) -> Vec<Expression> {
    let mut out = Vec::with_capacity(args.len());
    for arg in args {
        match unparen(&arg) {
            Expression::Function(f)
                if f.name.eq_ignore_ascii_case("concat")
                    && !f.quoted
                    && f.qualified_name.is_empty()
                    && !f.distinct
                    && !f.no_parens
                    && !f.args.is_empty() =>
            {
                out.extend(flatten(f.args.clone()));
            }
            _ => out.push(arg),
        }
    }
    out
}
