//! Text checked on HANA, a HANA error where DuckDB's result could differ:
//! `CAST(s AS SMALLINT | INTEGER | BIGINT)` (see "Text to integer" in the module
//! documentation), text as an `ORDER BY` key (see "Text order") and `lower(s)` (see "Case
//! mapping").

use super::build::cast;
use polyglot_sql::expressions::{
    BinaryOp, Case, DataType, Function, IsNull, Literal, RegexOptions, RegexpFunc,
};
use polyglot_sql::{DialectType, Expression};

/// The bounds of an integer type as text: its largest value and its smallest without the
/// `-`, of the same number of digits.
fn bounds(to: &DataType) -> Option<(&'static str, &'static str)> {
    match to {
        DataType::SmallInt { .. } => Some(("32767", "32768")),
        DataType::Int { .. } => Some(("2147483647", "2147483648")),
        DataType::BigInt { .. } => Some(("9223372036854775807", "9223372036854775808")),
        _ => None,
    }
}

/// `s LIKE_REGEXPR 'pattern'`.
fn matches(s: &Expression, pattern: String) -> Expression {
    Expression::RegexpLike(Box::new(RegexpFunc {
        options: Some(RegexOptions {
            source_dialect: Some(DialectType::HANA),
            source_name: "LIKE_REGEXPR".to_string(),
            negated: false,
            start: None,
            occurrence: None,
            flags: None,
            position_after: None,
        }),
        this: s.clone(),
        pattern: Expression::string(&pattern),
        flags: None,
    }))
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

/// `CAST(s AS to)` of a text `s` to an integer type, for HANA:
///
/// ```sql
/// CAST(CASE
///   WHEN s LIKE_REGEXPR '^(0|-?[1-9][0-9]{0,8})\z' THEN s
///   WHEN s LIKE_REGEXPR '^[1-9][0-9]{9}\z' AND s <= '2147483647' THEN s
///   WHEN s LIKE_REGEXPR '^-[1-9][0-9]{9}\z' AND s <= '-2147483648' THEN s
///   WHEN s IS NOT NULL THEN CONCAT(s, 'x')
/// END AS INTEGER)
/// ```
///
/// (for `INTEGER`; `SMALLINT` and `BIGINT` with their own bounds), the check written inside a
/// searched `CASE` `s` at each of its results that is not `NULL` (`CASE WHEN c THEN t END`
/// checks `t`): the same value, as the check of `NULL` is `NULL`. None for another type.
pub(super) fn text_to_integer(s: Expression, to: DataType) -> Option<Expression> {
    let (max, min) = bounds(&to)?;
    Some(cast(canonical_integer(s, max, min), to))
}

/// `s` where it is the canonical text of an integer within `-min` to `max`, a text no integer
/// type reads (`CONCAT(s, 'x')`) where it is other text, `NULL` where it is `NULL`.
fn canonical_integer(s: Expression, max: &str, min: &str) -> Expression {
    match s {
        Expression::Paren(p) => return canonical_integer(p.this, max, min),
        Expression::Case(mut c) if c.operand.is_none() => {
            let check = |e: Expression| match e {
                Expression::Null(_) => e,
                e => canonical_integer(e, max, min),
            };
            c.whens = c.whens.into_iter().map(|(w, t)| (w, check(t))).collect();
            c.else_ = c.else_.map(check);
            return Expression::Case(c);
        }
        _ => {}
    }
    let digits = max.len();
    let canonical = |e: Expression| (e, s.clone());
    let whens = vec![
        canonical(matches(
            &s,
            format!("^(0|-?[1-9][0-9]{{0,{}}})\\z", digits - 2),
        )),
        canonical(and(
            matches(&s, format!("^[1-9][0-9]{{{}}}\\z", digits - 1)),
            at_most(&s, max.to_string()),
        )),
        canonical(and(
            matches(&s, format!("^-[1-9][0-9]{{{}}}\\z", digits - 1)),
            at_most(&s, format!("-{min}")),
        )),
        (
            Expression::IsNull(Box::new(IsNull {
                this: s.clone(),
                not: true,
                postfix_form: false,
            })),
            Expression::Function(Box::new(Function::new(
                "CONCAT".to_string(),
                vec![s.clone(), Expression::string("x")],
            ))),
        ),
    ];
    Expression::Case(Box::new(Case {
        operand: None,
        whens,
        else_: None,
        comments: Vec::new(),
        inferred_type: None,
    }))
}

/// A HANA error for a non-`NULL` text `s` (`CAST('x' || s AS INTEGER)`), as text: of a value, so
/// there is no constant to fold.
pub(super) fn text_error(s: &Expression) -> Expression {
    cast(
        cast(
            Expression::Function(Box::new(Function::new(
                "CONCAT".to_string(),
                vec![Expression::string("x"), s.clone()],
            ))),
            DataType::Int {
                length: None,
                integer_spelling: false,
            },
        ),
        DataType::VarChar {
            length: None,
            parenthesized_length: false,
        },
    )
}

/// `e` where text `s` is printable ASCII (`' '` to `'~'`), a HANA error where it is other text,
/// `NULL` where it is `NULL`:
///
/// ```sql
/// CASE WHEN s LIKE_REGEXPR '^[ -~]*\z' THEN e
///   WHEN s IS NOT NULL THEN CAST(CAST(CONCAT('x', s) AS INTEGER) AS NVARCHAR(5000))
/// END
/// ```
fn if_ascii(s: Expression, e: Expression) -> Expression {
    let whens = vec![
        (matches(&s, "^[ -~]*\\z".to_string()), e),
        (
            Expression::IsNull(Box::new(IsNull {
                this: s.clone(),
                not: true,
                postfix_form: false,
            })),
            text_error(&s),
        ),
    ];
    Expression::Case(Box::new(Case {
        operand: None,
        whens,
        else_: None,
        comments: Vec::new(),
        inferred_type: None,
    }))
}

/// Text `s` as an `ORDER BY` key for HANA: `s` where it is printable ASCII ([`if_ascii`]).
pub(super) fn ascii_order_key(s: Expression) -> Expression {
    if_ascii(s.clone(), s)
}

/// `lower(s)` of text `s` for HANA: `LOWER(s)` where `s` is printable ASCII ([`if_ascii`]).
pub(super) fn ascii_lower(s: Expression) -> Expression {
    if_ascii(
        s.clone(),
        Expression::Lower(Box::new(polyglot_sql::expressions::UnaryFunc {
            this: s,
            original_name: None,
            inferred_type: None,
        })),
    )
}
