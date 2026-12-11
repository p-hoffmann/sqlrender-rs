//! PostgreSQL target rules (target side: they see the tree as the generator will).
//!
//! | polyglot's output | PostgreSQL |
//! |---|---|
//! | `MAKE_DATE(y, m, d)` (from `DATEFROMPARTS`) | `MAKE_DATE(CAST(y AS INT), CAST(m AS INT), CAST(d AS INT))` |
//!
//! `make_date` takes only `integer` arguments, and `EXTRACT` (polyglot's `YEAR(d)`,
//! `MONTH(d)`) returns `numeric` on PostgreSQL 14+, so `DATEFROMPARTS(YEAR(d), MONTH(d), 1)`
//! fails as `make_date(numeric, numeric, integer)`. A part that is an integer literal or
//! already cast to `INT` keeps its spelling. `DATETIMEFROMPARTS` needs no cast: on PostgreSQL
//! it is SqlRender's `TO_DATE(TO_CHAR(…))` pattern (`functions::rewrite`), not `MAKE_TIMESTAMP`.

use super::build::{cast, named_type};
use crate::ast::TransformCtx;
use polyglot_sql::expressions::{DataType, Literal};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::Expression;

pub(crate) fn int_date_parts(
    e: Expression,
    _ctx: &TransformCtx,
) -> polyglot_sql::Result<Expression> {
    transform_all(e, &|n| {
        Ok(match n {
            Expression::Function(mut f)
                if f.name.eq_ignore_ascii_case("MAKE_DATE") && f.args.len() == 3 =>
            {
                f.args = f
                    .args
                    .into_iter()
                    .map(|a| {
                        if is_int(&a) {
                            a
                        } else {
                            cast(a, named_type("INT"))
                        }
                    })
                    .collect();
                Expression::Function(f)
            }
            other => other,
        })
    })
}

/// An integer literal, or a cast to `INT` / `INTEGER`.
fn is_int(e: &Expression) -> bool {
    match e {
        Expression::Literal(l) => {
            matches!(l.as_ref(), Literal::Number(s) if s.bytes().all(|b| b.is_ascii_digit()))
        }
        Expression::Cast(c) => match &c.to {
            DataType::Int { .. } => true,
            DataType::Custom { name } => {
                name.eq_ignore_ascii_case("INT") || name.eq_ignore_ascii_case("INTEGER")
            }
            _ => false,
        },
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::pg;

    #[test]
    fn datefromparts_casts_parts_to_int() {
        // `EXTRACT` returns numeric on PostgreSQL 14+; `make_date` takes only integers.
        assert_eq!(
            pg("SELECT DATEFROMPARTS(YEAR(d), MONTH(d), 1) FROM t"),
            "SELECT MAKE_DATE(CAST(EXTRACT(YEAR FROM d) AS INT), CAST(EXTRACT(MONTH FROM d) AS INT), 1) FROM t"
        );
        // Integer literals stay as written.
        assert_eq!(
            pg("SELECT DATEFROMPARTS(2019, 1, 30)"),
            "SELECT MAKE_DATE(2019, 1, 30)"
        );
        // A part already cast to INT is not cast again.
        assert_eq!(
            pg("SELECT DATEFROMPARTS(CAST(y AS INT), m, 1) FROM t"),
            "SELECT MAKE_DATE(CAST(y AS INT), CAST(m AS INT), 1) FROM t"
        );
    }
}
