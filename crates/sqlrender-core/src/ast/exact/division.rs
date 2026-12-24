//! `/` of integers by an integer that is not a literal, and of an integral `DECIMAL` literal
//! times an integer, checked (see "Division" in the module documentation).

use super::build::{both, cast, double_type, unparen, FLOAT64};
use super::scope::{Clause, Scope};
use super::Result;
use crate::engine::types::{NType, Operand};
use polyglot_sql::expressions::{BinaryOp, Case, DataType, IsNull, Literal, Null};
use polyglot_sql::traversal::ExpressionWalk;
use polyglot_sql::Expression;

/// The integer value of a `DECIMAL` literal with no fraction (`1.0`, `100.0`), of at most 15
/// integer digits; None for any other expression.
fn integral_decimal(e: &Expression) -> Option<i64> {
    let Expression::Literal(l) = unparen(e) else {
        return None;
    };
    let Literal::Number(n) = l.as_ref() else {
        return None;
    };
    let (int, frac) = n.split_once('.')?;
    if int.is_empty()
        || int.len() > 15
        || !int.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b == b'0')
    {
        return None;
    }
    int.parse().ok()
}

/// Whether `op` is an integer on both engines.
fn integer(op: &Operand) -> bool {
    matches!(op, Operand::Typed(t)
        if matches!((&t.src, &t.dst), (NType::Int { .. }, NType::Int { .. })))
}

fn bigint() -> DataType {
    DataType::BigInt { length: None }
}

fn is_null(e: &Expression) -> Expression {
    Expression::IsNull(Box::new(IsNull {
        this: e.clone(),
        not: false,
        postfix_form: false,
    }))
}

fn between(e: &Expression, low: i64, high: i64) -> Expression {
    Expression::And(Box::new(BinaryOp::new(
        Expression::Gte(Box::new(BinaryOp::new(e.clone(), Expression::number(low)))),
        Expression::Lte(Box::new(BinaryOp::new(e.clone(), Expression::number(high)))),
    )))
}

impl Scope<'_, '_> {
    /// The target integer a numerator of a checked division stands for: an integer (`e`,
    /// `walked` as an operand), or an integral `DECIMAL` literal times an integer
    /// (`CAST(x AS BIGINT) * n`) where the pair converts such a product exactly
    /// (`Pair::exact_decimal_product`); None for anything else. The integer of a product is
    /// walked on its own, so only one without a `/` in it: walked again at each `/` it holds,
    /// a chain of such products would be walked 2^n times.
    fn integer_numerator(
        &self,
        e: Expression,
        walked: Result<(Expression, Operand)>,
        clause: Clause,
    ) -> Result<Option<Expression>> {
        let split = match unparen(&e) {
            Expression::Mul(op) if self.tr.pair.exact_decimal_product() => {
                match (integral_decimal(&op.left), integral_decimal(&op.right)) {
                    (Some(n), None) => Some((n, op.right.clone())),
                    (None, Some(n)) => Some((n, op.left.clone())),
                    _ => None,
                }
            }
            _ => None,
        };
        let split = split.filter(|(_, other)| !other.contains(|x| matches!(x, Expression::Div(_))));
        if let Some((literal, other)) = split {
            let (x, op) = self.operand(other, clause)?;
            if !integer(&op) {
                return Ok(None);
            }
            return Ok(Some(Expression::Mul(Box::new(BinaryOp::new(
                cast(x, bigint()),
                Expression::number(literal),
            )))));
        }
        let (n, op) = walked?;
        Ok(integer(&op).then_some(n))
    }

    /// `n / d` of an integer numerator (see [`Self::integer_numerator`]) and an integer `d`,
    /// a `DOUBLE` on the source, where the pair's rule admits it (`Pair::checked_division`,
    /// giving the bound 2^53):
    ///
    /// ```sql
    /// CASE WHEN n IS NULL OR d IS NULL THEN NULL
    ///   WHEN n >= -2^53 AND n <= 2^53 AND d >= 1 AND d <= 2^53
    ///     THEN CAST(n AS DOUBLE) / CAST(d AS DOUBLE)
    ///   ELSE CAST(CAST(CONCAT('x', CAST(d AS VARCHAR)) AS INTEGER) AS DOUBLE)
    /// END
    /// ```
    ///
    /// None where the rule does not admit it, or `n` or `d` is of another shape or type.
    ///
    /// `left_walked` is `left` walked as an operand, `right_walked` `right` where it was.
    pub(super) fn checked_division(
        &self,
        left: Expression,
        left_walked: Result<(Expression, Operand)>,
        right: Expression,
        right_walked: Option<Result<(Expression, Operand)>>,
        clause: Clause,
    ) -> Result<Option<(Expression, Operand)>> {
        let Some(bound) = self.tr.pair.checked_division() else {
            return Ok(None);
        };
        let Some(n) = self.integer_numerator(left, left_walked, clause)? else {
            return Ok(None);
        };
        let (d, op) = match right_walked {
            Some(walked) => walked,
            None => self.operand(right, clause),
        }?;
        if !integer(&op) {
            return Ok(None);
        }
        let null = Expression::Or(Box::new(BinaryOp::new(is_null(&n), is_null(&d))));
        let exact = Expression::And(Box::new(BinaryOp::new(
            between(&n, -bound, bound),
            between(&d, 1, bound),
        )));
        let quotient = Expression::Div(Box::new(BinaryOp::new(
            cast(n, double_type()),
            cast(d.clone(), double_type()),
        )));
        // The target's failure, of a value: no constant to fold.
        let failure = cast(
            self.tr.fail(&cast(
                d,
                DataType::VarChar {
                    length: None,
                    parenthesized_length: false,
                },
            ))?,
            double_type(),
        );
        Ok(Some((
            Expression::Case(Box::new(Case {
                operand: None,
                whens: vec![(null, Expression::Null(Null)), (exact, quotient)],
                else_: Some(failure),
                comments: Vec::new(),
                inferred_type: None,
            })),
            both(FLOAT64),
        )))
    }
}
