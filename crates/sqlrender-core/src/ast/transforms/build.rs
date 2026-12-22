//! Small constructors for the polyglot nodes the transforms emit.

use crate::dialect::TargetDialect;
use polyglot_sql::expressions::{
    BinaryOp, Cast, DataType, DateTimeField, ExtractFunc, Function, Literal, Paren,
};
use polyglot_sql::{DialectType, Expression};

/// A call `name(args)` that is already written for `target`'s SQL.
///
/// It carries `source_dialect = target`. polyglot's transform passes skip calls with
/// retained source semantics (their arguments are still visited), and its generator prints
/// a call whose source dialect is the target dialect unchanged, so the call reaches the
/// output exactly as built.
pub(super) fn target_func(target: TargetDialect, name: &str, args: Vec<Expression>) -> Expression {
    let mut f = Function::new(name, args);
    f.source_dialect = Some(polyglot_dialect(target));
    Expression::Function(Box::new(f))
}

/// Marks an existing call as already written for `target` (see [`target_func`]); keeps its
/// other fields (`DISTINCT`, ...).
pub(super) fn pin_to_target(f: &mut Function, target: TargetDialect) {
    f.source_dialect = Some(polyglot_dialect(target));
}

/// `f` renamed to `name` (unqualified) and marked as already written for `target` (see
/// [`pin_to_target`]). Renamed in place, so its other fields (`DISTINCT`, ...) stay: polyglot's
/// own renames (e.g. `COUNT_BIG` → `COUNT`) build a new call without them.
pub(super) fn renamed(mut f: Function, name: &str, target: TargetDialect) -> Expression {
    f.name = name.to_string();
    f.qualified_name.clear();
    pin_to_target(&mut f, target);
    Expression::Function(Box::new(f))
}

/// Name prefix of a call printed exactly as `NAME(arg, …)` (see [`verbatim`]).
pub(super) const VERBATIM: &str = "ohdsi:call:";

/// `name(args…)`, printed exactly so: polyglot neither transforms nor respells the call
/// (its generator respells some, e.g. upper-case date parts), only its arguments are
/// translated. A target pass turns it into text with [`verbatim_text`] (Redshift:
/// `redshift::spelling`; the other targets: `date_guard::as_written`).
pub(super) fn verbatim(target: TargetDialect, name: &str, args: Vec<Expression>) -> Expression {
    target_func(target, &format!("{VERBATIM}{name}"), args)
}

/// The text of a [`verbatim`] call, its arguments printed by `d`; `None`: not one.
pub(super) fn verbatim_text(
    f: &Function,
    d: &polyglot_sql::Dialect,
) -> Option<polyglot_sql::Result<String>> {
    let name = f.name.strip_prefix(VERBATIM)?;
    let args = f
        .args
        .iter()
        .map(|a| d.generate(a))
        .collect::<polyglot_sql::Result<Vec<_>>>();
    Some(args.map(|a| format!("{name}({})", a.join(", "))))
}

/// The polyglot dialect `target` is written in: its engine profile's base.
fn polyglot_dialect(target: TargetDialect) -> DialectType {
    crate::ast::engines::profile(target).base
}

/// `CAST(this AS to)`. A [`named_type`] is pinned: the cast also records it as its
/// `inferred_type` (metadata polyglot's passes leave alone), and the target-side
/// [`super::spelling`] pass restores it if polyglot respelled the type in between.
pub(super) fn cast(this: Expression, to: DataType) -> Expression {
    let pinned = matches!(to, DataType::Custom { .. }).then(|| to.clone());
    Expression::Cast(Box::new(Cast {
        this,
        to,
        trailing_comments: Vec::new(),
        double_colon_syntax: false,
        format: None,
        default: None,
        inferred_type: pinned,
    }))
}

pub(super) fn paren(this: Expression) -> Expression {
    Expression::Paren(Box::new(Paren {
        this,
        trailing_comments: Vec::new(),
    }))
}

pub(super) fn add(l: Expression, r: Expression) -> Expression {
    Expression::Add(Box::new(BinaryOp::new(l, r)))
}

pub(super) fn sub(l: Expression, r: Expression) -> Expression {
    Expression::Sub(Box::new(BinaryOp::new(l, r)))
}

pub(super) fn mul(l: Expression, r: Expression) -> Expression {
    Expression::Mul(Box::new(BinaryOp::new(l, r)))
}

pub(super) fn div(l: Expression, r: Expression) -> Expression {
    Expression::Div(Box::new(BinaryOp::new(l, r)))
}

pub(super) fn extract(field: DateTimeField, this: Expression) -> Expression {
    Expression::Extract(Box::new(ExtractFunc { this, field }))
}

pub(super) fn string(s: &str) -> Expression {
    Expression::string(s)
}

pub(super) fn number(n: i64) -> Expression {
    Expression::number(n)
}

/// The text of a string literal.
pub(super) fn string_value(e: &Expression) -> Option<&str> {
    match e {
        Expression::Literal(l) => match l.as_ref() {
            Literal::String(s) => Some(s),
            _ => None,
        },
        _ => None,
    }
}

/// A type printed exactly as `name` (polyglot prints its own `Int` as `INT`, and its tsql →
/// PostgreSQL pass turns `REAL` into `DOUBLE PRECISION` and `NUMERIC` into `DECIMAL`).
pub(super) fn named_type(name: &str) -> DataType {
    DataType::Custom {
        name: name.to_string(),
    }
}

/// `INTEGER` (polyglot's `Int` prints as `INT`).
pub(super) fn integer() -> DataType {
    named_type("INTEGER")
}

pub(super) fn timestamp() -> DataType {
    DataType::Timestamp {
        precision: None,
        timezone: false,
    }
}

/// `REAL`.
pub(super) fn real() -> DataType {
    named_type("REAL")
}

/// The bare word a T-SQL date-part argument is written as (`day`, `dd`, `mm`, ...), if `e`
/// is one.
pub(super) fn date_part_word(e: &Expression) -> Option<String> {
    match e {
        Expression::Var(v) => Some(v.this.to_ascii_lowercase()),
        Expression::Column(c) if c.table.is_none() && !c.name.quoted => {
            Some(c.name.name.to_ascii_lowercase())
        }
        Expression::Identifier(i) if !i.quoted => Some(i.name.to_ascii_lowercase()),
        _ => None,
    }
}

/// A call to `name` (case-insensitive) with `n` arguments.
pub(super) fn call_args<'a>(e: &'a Expression, name: &str, n: usize) -> Option<&'a [Expression]> {
    match e {
        Expression::Function(f) if f.name.eq_ignore_ascii_case(name) && f.args.len() == n => {
            Some(&f.args)
        }
        _ => None,
    }
}
