//! Values checked on the target, which fails where the source's result could differ (a
//! statement that fails on the target runs on the source): `CAST(s AS SMALLINT | INTEGER |
//! BIGINT)` of text (see "Text to integer" in the module documentation), text as an `ORDER BY`
//! key (see "Text order") and `lower(s)` (see "Case mapping"), each as the pair's rule says
//! (`Pair::checked_text_to_int`, `Pair::checked_text_order`, `Pair::checked_lower`), and the
//! failure itself ([`Translator::fail`], also written by `concat` and `/`). The checks are
//! the walker's; the calls they are built of, a regular expression match and a
//! concatenation, are the target's, as polyglot writes them (`regex_match`, `text_concat`).

use super::build::cast;
use super::scope::Translator;
use super::Result;
use crate::engine::rules::TextCheck;
use crate::engine::types::NType;
use crate::error::TranslateError;
use polyglot_sql::dialects::{regex_match, text_concat};
use polyglot_sql::expressions::{BinaryOp, Case, DataType, IsNull, Literal, UnaryFunc};
use polyglot_sql::Expression;

/// The largest value of a signed integer of `bits` and its smallest without the `-`, as text
/// (of the same number of digits).
fn bounds(bits: u8) -> (String, String) {
    let max = (1i128 << (bits - 1)) - 1;
    (max.to_string(), (max + 1).to_string())
}

fn and(a: Expression, b: Expression) -> Expression {
    Expression::And(Box::new(BinaryOp::new(a, b)))
}

fn at_most(s: &Expression, bound: String) -> Expression {
    Expression::Lte(Box::new(BinaryOp::new(
        s.clone(),
        Expression::Literal(Box::new(Literal::String(bound))),
    )))
}

fn not_null(s: &Expression) -> Expression {
    Expression::IsNull(Box::new(IsNull {
        this: s.clone(),
        not: true,
        postfix_form: false,
    }))
}

fn searched(whens: Vec<(Expression, Expression)>) -> Expression {
    Expression::Case(Box::new(Case {
        operand: None,
        whens,
        else_: None,
        comments: Vec::new(),
        inferred_type: None,
    }))
}

/// The source's text type, as a `CAST` writes it.
pub(super) fn text_type() -> DataType {
    DataType::VarChar {
        length: None,
        parenthesized_length: false,
    }
}

impl Translator<'_> {
    /// A call of the target's that a check is built of (polyglot's `regex_match` or
    /// `text_concat`): a target without one declines with polyglot's construct.
    fn target_call(&self, call: polyglot_sql::Result<Expression>) -> Result<Expression> {
        call.map_err(|e| match e {
            polyglot_sql::Error::Unsupported { feature, .. } => TranslateError::Unsupported {
                construct: feature,
                target: self.plan.to.engine.name().to_string(),
            },
            other => crate::ast::engine_error(&other),
        })
    }

    /// The text `a` followed by the text `b`, as the target writes it (`CONCAT(a, b)`).
    fn concat2(&self, a: Expression, b: Expression) -> Result<Expression> {
        self.target_call(text_concat(self.plan.to.base, a, b))
    }

    /// The target's failure for a non-`NULL` text `s` (`Pair::fails_on_value`):
    /// `CAST(CONCAT('x', s) AS INTEGER)`, a text no integer type reads, built from a value so
    /// that there is no constant to fold.
    pub(super) fn fail(&self, s: &Expression) -> Result<Expression> {
        Ok(cast(
            self.concat2(Expression::string("x"), s.clone())?,
            DataType::Int {
                length: None,
                integer_spelling: false,
            },
        ))
    }

    /// [`Self::fail`] as text.
    pub(super) fn fail_as_text(&self, s: &Expression) -> Result<Expression> {
        Ok(cast(self.fail(s)?, text_type()))
    }

    /// `s` matched by the target's regular expression `pattern` (ASCII) followed by `check`'s
    /// end-of-text escape: `s <regex> '<pattern><end>'`.
    fn matches(&self, check: &TextCheck, s: &Expression, pattern: &str) -> Result<Expression> {
        self.target_call(regex_match(
            self.plan.to.base,
            s.clone(),
            Expression::string(format!("{pattern}{}", check.end)),
        ))
    }

    /// `CAST(s AS to)` of a text `s` to the signed integer `to` (`ty` as written), checked:
    ///
    /// ```sql
    /// CAST(CASE
    ///   WHEN s <regex> '^(0|-?[1-9][0-9]{0,8})<end>' THEN s
    ///   WHEN s <regex> '^[1-9][0-9]{9}<end>' AND s <= '2147483647' THEN s
    ///   WHEN s <regex> '^-[1-9][0-9]{9}<end>' AND s <= '-2147483648' THEN s
    ///   WHEN s IS NOT NULL THEN CONCAT(s, 'x')
    /// END AS INTEGER)
    /// ```
    ///
    /// (for a 32-bit integer; other widths with their own bounds), the check written inside a
    /// searched `CASE` `s` at each of its results that is not `NULL` (`CASE WHEN c THEN t END`
    /// checks `t`): the same value, as the check of `NULL` is `NULL`. None for another type.
    pub(super) fn text_to_integer(
        &self,
        check: &TextCheck,
        s: Expression,
        to: &NType,
        ty: DataType,
    ) -> Result<Option<Expression>> {
        let NType::Int { bits, signed: true } = to else {
            return Ok(None);
        };
        let (max, min) = bounds(*bits);
        Ok(Some(cast(
            self.canonical_integer(check, s, &max, &min)?,
            ty,
        )))
    }

    /// `s` where it is the canonical text of an integer within `-min` to `max`, a text no
    /// integer type reads (`CONCAT(s, 'x')`) where it is other text, `NULL` where it is `NULL`.
    fn canonical_integer(
        &self,
        check: &TextCheck,
        s: Expression,
        max: &str,
        min: &str,
    ) -> Result<Expression> {
        match s {
            Expression::Paren(p) => return self.canonical_integer(check, p.this, max, min),
            Expression::Case(mut c) if c.operand.is_none() => {
                let checked = |e: Expression| match e {
                    Expression::Null(_) => Ok(e),
                    e => self.canonical_integer(check, e, max, min),
                };
                c.whens = c
                    .whens
                    .into_iter()
                    .map(|(w, t)| Ok((w, checked(t)?)))
                    .collect::<Result<_>>()?;
                c.else_ = c.else_.map(checked).transpose()?;
                return Ok(Expression::Case(c));
            }
            _ => {}
        }
        let digits = max.len();
        let canonical = |e: Expression| (e, s.clone());
        Ok(searched(vec![
            canonical(self.matches(
                check,
                &s,
                &format!("^(0|-?[1-9][0-9]{{0,{}}})", digits - 2),
            )?),
            canonical(and(
                self.matches(check, &s, &format!("^[1-9][0-9]{{{}}}", digits - 1))?,
                at_most(&s, max.to_string()),
            )),
            canonical(and(
                self.matches(check, &s, &format!("^-[1-9][0-9]{{{}}}", digits - 1))?,
                at_most(&s, format!("-{min}")),
            )),
            (
                not_null(&s),
                self.concat2(s.clone(), Expression::string("x"))?,
            ),
        ]))
    }

    /// `e` where text `s` is printable ASCII (`' '` to `'~'`), the target's failure where it is
    /// other text, `NULL` where it is `NULL`:
    ///
    /// ```sql
    /// CASE WHEN s <regex> '^[ -~]*<end>' THEN e
    ///   WHEN s IS NOT NULL THEN CAST(CAST(CONCAT('x', s) AS INTEGER) AS VARCHAR)
    /// END
    /// ```
    fn if_ascii(&self, check: &TextCheck, s: Expression, e: Expression) -> Result<Expression> {
        Ok(searched(vec![
            (self.matches(check, &s, "^[ -~]*")?, e),
            (not_null(&s), self.fail_as_text(&s)?),
        ]))
    }

    /// Text `s` as an `ORDER BY` key: `s` where it is printable ASCII ([`Self::if_ascii`]).
    pub(super) fn ascii_order_key(&self, check: &TextCheck, s: Expression) -> Result<Expression> {
        self.if_ascii(check, s.clone(), s)
    }

    /// `lower(s)` of text `s`: `LOWER(s)` where `s` is printable ASCII ([`Self::if_ascii`]).
    pub(super) fn ascii_lower(&self, check: &TextCheck, s: Expression) -> Result<Expression> {
        self.if_ascii(
            check,
            s.clone(),
            Expression::Lower(Box::new(UnaryFunc {
                this: s,
                original_name: None,
                inferred_type: None,
            })),
        )
    }
}
