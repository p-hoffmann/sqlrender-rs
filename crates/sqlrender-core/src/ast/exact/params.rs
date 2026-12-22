use super::build::unparen;
use polyglot_sql::expressions::{Literal, Parameter, ParameterStyle};
use polyglot_sql::traversal::ExpressionWalk;
use polyglot_sql::Expression;

/// Whether `e` holds a parameter (`$n`, `?` or a named one) anywhere.
pub(super) fn has_parameter(e: &Expression) -> bool {
    e.contains(|x| matches!(x, Expression::Parameter(_) | Expression::Placeholder(_)))
}

/// Whether `e` is `upper(…)`, in parentheses or not.
pub(super) fn case_mapped(e: &Expression) -> bool {
    matches!(unparen(e), Expression::Upper(_))
}

/// Whether `e` is, in parentheses or not, an ASCII string literal without a lower-case letter
/// (`a` to `z`) or `upper` of an ASCII string literal: the same ASCII text on both engines,
/// which `upper(s)` equals exactly when a case-insensitive match would (see "Case mapping").
pub(super) fn upper_constant(e: &Expression) -> bool {
    let ascii = |e: &Expression, lower_ok: bool| {
        matches!(unparen(e), Expression::Literal(l)
            if matches!(l.as_ref(), Literal::String(s)
                if s.is_ascii() && (lower_ok || !s.bytes().any(|b| b.is_ascii_lowercase()))))
    };
    match unparen(e) {
        Expression::Upper(f) => ascii(&f.this, true),
        e => ascii(e, false),
    }
}

/// The number `n` of a positional parameter `$n`; None for any other parameter.
pub(super) fn dollar_index(p: &Parameter) -> Option<u32> {
    match (p.style, p.index, &p.name, &p.expression) {
        (ParameterStyle::Dollar, Some(n), None, None)
            if n >= 1 && !p.quoted && !p.string_quoted =>
        {
            Some(n)
        }
        _ => None,
    }
}

/// The number `n` of `e` if it is `$n`, in parentheses or not.
pub(super) fn dollar_parameter(e: &Expression) -> Option<u32> {
    match unparen(e) {
        Expression::Parameter(p) => dollar_index(p),
        _ => None,
    }
}

/// The parameter `n` of `e`, if `e` is `upper($n)` (in parentheses or not): a constant against
/// `upper` of other text when its value is ASCII (see "Case mapping").
pub(super) fn upper_parameter(e: &Expression) -> Option<u32> {
    match unparen(e) {
        Expression::Upper(f) => dollar_parameter(&f.this),
        _ => None,
    }
}
