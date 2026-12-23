//! The source's `concat(a, b, …)`, checked (see "concat" in the module documentation).

use super::build::{both, cast, text, unary, unparen};
use super::expr::is_text;
use super::scope::{Clause, Scope};
use super::text_guard::{fail_as_text, text_type};
use super::Result;
use crate::engine::label::class;
use crate::engine::semantics::FnId;
use crate::engine::types::{NType, Operand};
use polyglot_sql::expressions::{BinaryOp, Case, DPipe, Literal, VarArgFunc};
use polyglot_sql::Expression;

fn string(s: &str) -> Expression {
    Expression::Literal(Box::new(Literal::String(s.to_string())))
}

impl Scope<'_, '_> {
    /// `concat(a, b, …)` of text and integers, `NULL`s skipped, where the pair's rule admits
    /// it (`Pair::checked_concat`, giving the longest result `max`):
    ///
    /// ```sql
    /// CASE WHEN LENGTH(COALESCE(a, '')) + LENGTH(COALESCE(b, '')) + … <= max
    ///   THEN COALESCE(a, '') || COALESCE(b, '') || …
    ///   ELSE CAST(CAST(CONCAT('x', COALESCE(a, '')) AS INTEGER) AS VARCHAR)
    /// END
    /// ```
    ///
    /// an integer argument written `CAST(i AS VARCHAR)` (the same text on both, as the pair's
    /// cast rule says), a `NULL` literal left out. A `concat` argument is read as its
    /// arguments: never `NULL`, it is the same text.
    pub(super) fn concat(
        &self,
        args: Vec<Expression>,
        clause: Clause,
        name: &str,
    ) -> Result<(Expression, Operand)> {
        let pair = self.tr.pair;
        let Some(max) = pair.checked_concat() else {
            return self.tr.decline(format_args!(
                "function {name} (no verified {} mapping)",
                self.tr.to_name()
            ));
        };
        let mut parts = Vec::with_capacity(args.len());
        for arg in self.flatten(args) {
            let (e, op) = self.expr(arg, clause)?;
            let e = match &op {
                Operand::Null => continue,
                op if is_text(op) => e,
                op if source_int(op) && pair.cast(op, &text()).agrees() => cast(e, text_type()),
                op => return self.tr.decline(format_args!("concat of {:?}", class(op))),
            };
            parts.push(Expression::Coalesce(Box::new(VarArgFunc {
                expressions: vec![e, string("")],
                original_name: None,
                inferred_type: None,
            })));
        }
        let Some(first) = parts.first().cloned() else {
            // Every argument a NULL literal: the source's ''.
            return self.tr.decline("concat of NULL literals only");
        };
        let joined = parts
            .iter()
            .cloned()
            .reduce(|a, b| {
                Expression::DPipe(Box::new(DPipe {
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
            Expression::number(i64::from(max)),
        )));
        Ok((
            Expression::Case(Box::new(Case {
                operand: None,
                whens: vec![(fits, joined)],
                else_: Some(fail_as_text(&first)),
                comments: Vec::new(),
                inferred_type: None,
            })),
            both(text()),
        ))
    }

    /// `args` with every `concat(…)` among them replaced by its own arguments, at any depth.
    fn flatten(&self, args: Vec<Expression>) -> Vec<Expression> {
        let concat = |name: &str| {
            let k = self.tr.key(name);
            self.tr
                .pair
                .from
                .functions
                .iter()
                .any(|f| f.id == FnId::Concat && f.names.iter().any(|n| *n == k))
        };
        let mut out = Vec::with_capacity(args.len());
        for arg in args {
            match unparen(&arg) {
                Expression::Function(f)
                    if concat(&f.name)
                        && !f.quoted
                        && f.qualified_name.is_empty()
                        && !f.distinct
                        && !f.no_parens
                        && !f.args.is_empty() =>
                {
                    out.extend(self.flatten(f.args.clone()));
                }
                _ => out.push(arg),
            }
        }
        out
    }
}

/// Whether `op` is an integer on the source.
fn source_int(op: &Operand) -> bool {
    matches!(op, Operand::Typed(t) if matches!(t.src, NType::Int { .. }))
}
