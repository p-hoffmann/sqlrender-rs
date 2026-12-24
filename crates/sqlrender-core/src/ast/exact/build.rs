use super::scope::Col;
use super::Result;
use crate::engine::types::{NType, Operand, Typed};
use polyglot_sql::expressions::{
    AggFunc, Cast, CollationExpr, Column, CountFunc, DataType, Identifier, Literal, Null, Paren,
    UnaryFunc,
};
use polyglot_sql::Expression;

pub(super) fn quoted(name: &str) -> Identifier {
    Identifier::quoted(name)
}

pub(super) fn column(qualifier: &str, col: &Col) -> Expression {
    let e = Expression::Column(Box::new(Column {
        name: quoted(&col.name),
        table: Some(quoted(qualifier)),
        join_mark: false,
        trailing_comments: Vec::new(),
        span: None,
        inferred_type: None,
    }));
    if col.as_double {
        cast(e, double_type())
    } else {
        e
    }
}

pub(super) fn double_type() -> DataType {
    DataType::Double {
        precision: None,
        scale: None,
    }
}

/// `this COLLATE "name"`.
pub(super) fn collated(this: Expression, name: &str) -> Expression {
    Expression::Collation(Box::new(CollationExpr {
        this,
        collation: name.to_string(),
        quoted: false,
        double_quoted: true,
    }))
}

pub(super) fn cast(this: Expression, to: DataType) -> Expression {
    Expression::Cast(Box::new(Cast {
        this,
        to,
        trailing_comments: Vec::new(),
        double_colon_syntax: false,
        format: None,
        default: None,
        inferred_type: None,
    }))
}

pub(super) fn paren(this: Expression) -> Expression {
    Expression::Paren(Box::new(Paren {
        this,
        trailing_comments: Vec::new(),
    }))
}

pub(super) fn number(n: &str) -> Expression {
    Expression::Literal(Box::new(Literal::Number(n.to_string())))
}

/// `e`, leaving `NULL` in its place.
pub(super) fn take(e: &mut Expression) -> Expression {
    std::mem::replace(e, Expression::Null(Null))
}

/// `e` without the parentheses around it.
pub(super) fn unparen(mut e: &Expression) -> &Expression {
    while let Expression::Paren(p) = e {
        e = &p.this;
    }
    e
}

/// A numeric literal (in parentheses or not).
pub(super) fn numeric_literal(e: &Expression) -> bool {
    matches!(unparen(e), Expression::Literal(l) if matches!(l.as_ref(), Literal::Number(_)))
}

/// An integer literal of at least 1 (in parentheses or not): a `DOUBLE` times it is zero only
/// when the `DOUBLE` is (no underflow), and an integer over it is zero only when the integer is.
pub(super) fn positive_integer(e: &Expression) -> bool {
    matches!(unparen(e), Expression::Literal(l) if matches!(l.as_ref(), Literal::Number(n)
        if is_number(n) && !n.contains('.') && n.bytes().any(|b| b != b'0')))
}

/// The integer literal 0.
pub(super) fn is_zero(e: &Expression) -> bool {
    match e {
        Expression::Literal(l) => {
            matches!(l.as_ref(), Literal::Number(n) if n.bytes().all(|b| b == b'0'))
        }
        _ => false,
    }
}

pub(super) fn unary(this: Expression) -> Box<UnaryFunc> {
    Box::new(UnaryFunc {
        this,
        original_name: None,
        inferred_type: None,
    })
}

pub(super) fn agg(this: Expression) -> AggFunc {
    AggFunc {
        this,
        distinct: false,
        filter: None,
        order_by: Vec::new(),
        name: None,
        ignore_nulls: None,
        having_max: None,
        limit: None,
        inferred_type: None,
    }
}

/// `count(this)`.
pub(super) fn count_of(this: Expression) -> Expression {
    Expression::Count(Box::new(CountFunc {
        this: Some(this),
        star: false,
        distinct: false,
        filter: None,
        ignore_nulls: None,
        original_name: None,
        inferred_type: None,
    }))
}

/// A predicate's translation.
pub(super) fn predicate(e: Expression) -> Result<(Expression, Operand)> {
    Ok((e, Operand::Predicate))
}

/// A value of type `n` on both engines (a literal's, a call's result).
pub(super) fn both(n: NType) -> Operand {
    Operand::Typed(Typed {
        src: n.clone(),
        dst: n,
        cast_dst: None,
    })
}

/// A signed integer of `bits` bits.
pub(super) fn int(bits: u8) -> NType {
    NType::Int { bits, signed: true }
}

/// Text of no bound.
pub(super) fn text() -> NType {
    NType::Text {
        max_units: None,
        fixed: false,
    }
}

/// A 64-bit float.
pub(super) const FLOAT64: NType = NType::Float { bits: 64 };

/// Whether `e`, as written for the target, is a string literal: ASCII (see "Allow-list"), so
/// it orders against any text alike on both engines (an ASCII character sorts before every
/// other character in UTF-8 and in UTF-16).
pub(super) fn ascii_text(e: &Expression) -> bool {
    matches!(unparen(e), Expression::Literal(l) if matches!(l.as_ref(), Literal::String(_)))
}

/// Whether `op` is of a type `ok` takes on the source (`false` for `NULL` and a predicate).
pub(super) fn source_is(op: &Operand, ok: impl Fn(&NType) -> bool) -> bool {
    matches!(op, Operand::Typed(t) if ok(&t.src))
}

/// A number literal of the same type on DuckDB and HANA: an integer within `INTEGER`
/// (DuckDB's type for it; a larger one is `BIGINT` or `HUGEINT`), or a decimal of at most 18
/// digits (DuckDB's widest `DECIMAL` of 64 bits).
pub(super) fn is_number(n: &str) -> bool {
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    match n.split_once('.') {
        None => !n.is_empty() && digits(n) && n.parse::<i32>().is_ok(),
        Some((int, frac)) => {
            let int = int.trim_start_matches('0');
            n != "." && digits(int) && digits(frac) && int.len() + frac.len() <= 18
        }
    }
}

/// A date as `yyyy-mm-dd`, which DuckDB and HANA read alike.
pub(super) fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            _ => c.is_ascii_digit(),
        })
        && matches!(s[5..7].parse::<u32>(), Ok(1..=12))
        && matches!(s[8..10].parse::<u32>(), Ok(1..=31))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_literals() {
        for n in [
            "1",
            "2147483647",
            "10.5",
            ".5",
            "5.",
            "0.000000000000000001",
            "1234567890.12345678",
        ] {
            assert!(is_number(n), "{n}");
        }
        for n in [
            "",
            ".",
            "2147483648",
            "99999999999",
            "1e10",
            "0x10",
            "1_000",
            "1.2.3",
            "-1",
            "1234567890.123456789",
        ] {
            assert!(!is_number(n), "{n}");
        }
    }

    #[test]
    fn date_literals() {
        assert!(is_date("2020-01-31"));
        for s in [
            "2020-1-1",
            "2020-13-01",
            "2020-01-00",
            "20200101",
            "2020-01-01 10:00",
        ] {
            assert!(!is_date(s), "{s}");
        }
    }
}
