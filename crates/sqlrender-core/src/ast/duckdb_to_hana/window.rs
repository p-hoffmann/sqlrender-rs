use super::build::{agg, cast, count_of, double_type, paren};
use super::scope::{Clause, Scope};
use super::types::{computes, extremum, orderable, Class, Width};
use super::{unsupported, Result};
use polyglot_sql::expressions::{
    BinaryOp, DataType, Ordered, Over, WindowFrame, WindowFrameBound, WindowFrameKind,
    WindowFunction,
};
use polyglot_sql::Expression;

impl Scope<'_, '_> {
    /// A window function (see "Windows" in the module documentation).
    pub(super) fn window(&self, w: WindowFunction, clause: Clause) -> Result<(Expression, Class)> {
        use Expression as E;
        let Over {
            window_name,
            partition_by,
            order_by,
            frame,
            alias,
        } = w.over;
        if w.keep.is_some() || window_name.is_some() || alias.is_some() {
            return unsupported("DuckDB window function with a named window or KEEP");
        }
        let mut partition = Vec::with_capacity(partition_by.len());
        for e in partition_by {
            // One value for the whole statement: one partition, as without it.
            if statement_constant(&e) {
                continue;
            }
            let (e, class) = self.expr(e, clause)?;
            if !orderable(class) {
                return unsupported(format!("DuckDB PARTITION BY {class:?}"));
            }
            partition.push(e);
        }
        let mut order = Vec::with_capacity(order_by.len());
        for ord in order_by {
            order.push(self.ordered(ord, clause)?);
        }
        let whole = match &frame {
            None => false,
            Some(f) => match frame_kind(f) {
                Some(whole) => whole,
                None => {
                    return unsupported(
                        "DuckDB window frame other than the default or the whole partition",
                    )
                }
            },
        };
        let ranking = matches!(w.this, E::RowNumber(_) | E::Rank(_) | E::DenseRank(_));
        if ranking && frame.is_some() {
            return unsupported("DuckDB window frame of a ranking function");
        }
        // An aggregate over the whole partition does not depend on the order.
        if whole {
            order.clear();
        }
        let over = |this: Expression| window_of(this, &partition, &order);
        let wide = Class::Int(Width::Wide);
        match w.this {
            E::RowNumber(r) => {
                let by: Vec<&Expression> = partition
                    .iter()
                    .chain(order.iter().map(|o| &o.this))
                    .collect();
                if !self.total(&by) {
                    // Rows equal in the order are numbered in any order, on either engine.
                    return unsupported(
                        "DuckDB row_number() whose order is not total (ties numbered in any order)",
                    );
                }
                Ok((over(E::RowNumber(r)), wide))
            }
            E::Rank(r) if r.order_by.is_none() && r.args.is_empty() && !order.is_empty() => {
                Ok((over(E::Rank(r)), wide))
            }
            E::DenseRank(d) if d.args.is_empty() && !order.is_empty() => {
                Ok((over(E::DenseRank(d)), wide))
            }
            E::Rank(_) | E::DenseRank(_) => {
                unsupported("DuckDB rank() or dense_rank() without ORDER BY or with arguments")
            }
            E::Count(c) => {
                if c.distinct {
                    return unsupported("DuckDB count(DISTINCT …) OVER (…)");
                }
                let (count, class) = self.count(*c, clause)?;
                Ok((over(count), class))
            }
            E::Sum(a) => {
                let (this, _) = self.aggregate(
                    *a,
                    clause,
                    "sum",
                    |c| matches!(c, Class::Int(w) if computes(w)),
                )?;
                // DuckDB sums integers into a HUGEINT; HANA fails past BIGINT.
                let sum = over(E::Sum(Box::new(agg(this))));
                Ok((cast(sum, DataType::BigInt { length: None }), wide))
            }
            E::Avg(a) => {
                let (this, _) =
                    self.aggregate(*a, clause, "avg", |c| c == Class::Int(Width::Narrow))?;
                // DuckDB: the integer sum as a DOUBLE over the count as a DOUBLE.
                let sum = cast(over(E::Sum(Box::new(agg(this.clone())))), double_type());
                let count = cast(over(count_of(this)), double_type());
                Ok((
                    paren(E::Div(Box::new(BinaryOp::new(sum, count)))),
                    Class::Double,
                ))
            }
            E::Min(a) => {
                let (this, class) = self.aggregate(*a, clause, "min", extremum)?;
                Ok((over(E::Min(Box::new(agg(this)))), class))
            }
            E::Max(a) => {
                let (this, class) = self.aggregate(*a, clause, "max", extremum)?;
                Ok((over(E::Max(Box::new(agg(this)))), class))
            }
            _ => unsupported(
                "DuckDB window function other than count, sum, avg, min, max, row_number, rank \
                 and dense_rank",
            ),
        }
    }
}

/// `this OVER (PARTITION BY partition ORDER BY order)`, with the default frame.
pub(super) fn window_of(
    this: Expression,
    partition: &[Expression],
    order: &[Ordered],
) -> Expression {
    Expression::WindowFunction(Box::new(WindowFunction {
        this,
        over: Over {
            window_name: None,
            partition_by: partition.to_vec(),
            order_by: order.to_vec(),
            frame: None,
            alias: None,
        },
        keep: None,
        inferred_type: None,
    }))
}

/// A window frame DuckDB and HANA read alike: `Some(false)` for the default frame (`RANGE
/// BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW`: the rows up to the last of the current row's
/// peers), `Some(true)` for the whole partition (`ROWS` or `RANGE BETWEEN UNBOUNDED PRECEDING
/// AND UNBOUNDED FOLLOWING`), else None. A `ROWS` frame ending at the current row depends on
/// the order of peers, which neither engine defines.
pub(super) fn frame_kind(f: &WindowFrame) -> Option<bool> {
    use WindowFrameBound::{CurrentRow, UnboundedFollowing, UnboundedPreceding};
    if f.exclude.is_some() || f.start != UnboundedPreceding {
        return None;
    }
    match (f.kind, &f.end) {
        (WindowFrameKind::Rows | WindowFrameKind::Range, Some(UnboundedFollowing)) => Some(true),
        (WindowFrameKind::Range, None | Some(CurrentRow)) => Some(false),
        _ => None,
    }
}

/// Whether `e` has one value for the whole statement (`current_user`), on DuckDB.
pub(super) fn statement_constant(e: &Expression) -> bool {
    match e {
        Expression::CurrentUser(u) => u.this.is_none(),
        Expression::Function(f) => {
            f.args.is_empty()
                && f.qualified_name.is_empty()
                && !f.quoted
                && f.name.eq_ignore_ascii_case("current_user")
        }
        _ => false,
    }
}
