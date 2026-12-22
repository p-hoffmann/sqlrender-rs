//! `/` of integers by an integer that is not a literal, and of an integral `DECIMAL` literal
//! times an integer (see "Division" in the module documentation).

use super::build::{cast, double_type, unparen};
use super::scope::{Clause, Scope};
use super::types::Class;
use super::Result;
use polyglot_sql::expressions::{BinaryOp, Case, DataType, Function, IsNull, Literal};
use polyglot_sql::Expression;

/// 2^53: every integer up to it in magnitude is a `DOUBLE` exactly.
const EXACT: i64 = 1 << 53;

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
    /// The HANA integer a numerator of a guarded division stands for: an integer, or an
    /// integral `DECIMAL` literal times an integer (`CAST(x AS BIGINT) * n`); None for
    /// anything else.
    fn integer_numerator(&self, e: Expression, clause: Clause) -> Result<Option<Expression>> {
        let split = match unparen(&e) {
            Expression::Mul(op) => {
                match (integral_decimal(&op.left), integral_decimal(&op.right)) {
                    (Some(n), None) => Some((n, op.right.clone())),
                    (None, Some(n)) => Some((n, op.left.clone())),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some((literal, other)) = split {
            let (x, class) = self.operand(other, clause)?;
            if !matches!(class, Class::Int(_)) {
                return Ok(None);
            }
            return Ok(Some(Expression::Mul(Box::new(BinaryOp::new(
                cast(x, bigint()),
                Expression::number(literal),
            )))));
        }
        let (n, class) = self.operand(e, clause)?;
        Ok(matches!(class, Class::Int(_)).then_some(n))
    }

    /// `n / d` of an integer numerator (see [`Self::integer_numerator`]) and an integer `d`,
    /// a `DOUBLE` on DuckDB, for HANA:
    ///
    /// ```sql
    /// CASE WHEN n IS NULL OR d IS NULL THEN NULL
    ///   WHEN n >= -2^53 AND n <= 2^53 AND d >= 1 AND d <= 2^53
    ///     THEN CAST(n AS DOUBLE) / CAST(d AS DOUBLE)
    ///   ELSE CAST(CAST(CONCAT('x', CAST(d AS NVARCHAR(5000))) AS INTEGER) AS DOUBLE)
    /// END
    /// ```
    ///
    /// None where `n` or `d` is of another shape or class.
    pub(super) fn guarded_division(
        &self,
        left: Expression,
        right: Expression,
        clause: Clause,
    ) -> Result<Option<(Expression, Class)>> {
        let Some(n) = self.integer_numerator(left, clause)? else {
            return Ok(None);
        };
        let (d, class) = self.operand(right, clause)?;
        if !matches!(class, Class::Int(_)) {
            return Ok(None);
        }
        let null = Expression::Or(Box::new(BinaryOp::new(is_null(&n), is_null(&d))));
        let exact = Expression::And(Box::new(BinaryOp::new(
            between(&n, -EXACT, EXACT),
            between(&d, 1, EXACT),
        )));
        let quotient = Expression::Div(Box::new(BinaryOp::new(
            cast(n, double_type()),
            cast(d.clone(), double_type()),
        )));
        // A HANA error, of a value: no constant to fold.
        let error = cast(
            cast(
                Expression::Function(Box::new(Function::new(
                    "CONCAT".to_string(),
                    vec![
                        Expression::Literal(Box::new(Literal::String("x".to_string()))),
                        cast(
                            d,
                            DataType::VarChar {
                                length: None,
                                parenthesized_length: false,
                            },
                        ),
                    ],
                ))),
                DataType::Int {
                    length: None,
                    integer_spelling: false,
                },
            ),
            double_type(),
        );
        Ok(Some((
            Expression::Case(Box::new(Case {
                operand: None,
                whens: vec![
                    (null, Expression::Null(polyglot_sql::expressions::Null)),
                    (exact, quotient),
                ],
                else_: Some(error),
                comments: Vec::new(),
                inferred_type: None,
            })),
            Class::Double,
        )))
    }
}
