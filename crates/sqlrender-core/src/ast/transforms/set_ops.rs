//! Long `UNION` chains.
//!
//! polyglot parses `a UNION ALL b UNION ALL c …` left-deep, so the tree is as deep as the
//! chain is long. Generated OHDSI SQL (one branch per concept set or analysis) easily has
//! more than 512 branches, the AST depth polyglot's built-in dialect transforms allow
//! (`Dialect::transform` always uses the dialect's default complexity guard; only the
//! outer transpile call takes ours, see `ast::complexity_guard`).
//!
//! - [`balance`] (source side, last) rebuilds a chain of at least [`MIN_CHAIN`] links of
//!   the same operator (`UNION` or `UNION ALL`) as a balanced tree. Both operators are
//!   associative, so the result is the same, and polyglot's transforms see a shallow tree.
//! - [`flatten`] (target side, last) turns it back into the left-deep chain, so the
//!   generator prints `a UNION ALL b UNION ALL c …` exactly as for a short chain. A chain of
//!   more than [`MAX_FLAT`] operands stays balanced above that size: a left-deep chain that long
//!   would exceed the generator's depth limit, and the generator prints a balanced chain the
//!   same way (without parentheses). Parsed SQL cannot have such a chain (the parser's depth
//!   limit stops it first), but a pass can build one (IRIS's multi-row `VALUES`).
//!
//! Both only ever dissolve and rebuild links that are plain unions (no `WITH`, `ORDER BY`,
//! `LIMIT`, ...) with the chain's operator, which associativity makes safe; the chain's top
//! node keeps its modifiers. `INTERSECT` / `EXCEPT` chains are left alone (`EXCEPT` is not associative); one deeper
//! than polyglot's limit is an engine error naming the limit.

use crate::ast::TransformCtx;
use polyglot_sql::expressions::{Null, Union};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::Expression;

/// Chains shorter than this are left as parsed.
const MIN_CHAIN: usize = 64;

/// The most operands [`flatten`] puts in one left-deep chain.
const MAX_FLAT: usize = 2048;

/// Source side: balances long `UNION` chains.
///
/// `transform_all` is bottom-up, so a chain's nodes are seen from the bottom: the node whose
/// left spine first reaches [`MIN_CHAIN`] rebuilds its whole subtree, and so does every
/// [`MIN_CHAIN`]-th node above it (each rebuild leaves a spine of only `log2(n)` nodes).
/// A rebuild collects all operands of the subtree, so the final tree is fully balanced.
pub(crate) fn balance(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    transform_all(e, &|n| match n {
        Expression::Union(mut top) if spine_len(&top) >= MIN_CHAIN => {
            let children = [take(&mut top.left), take(&mut top.right)];
            let mut operands = operands(&top, children);
            let right = operands.split_off(operands.len() / 2);
            top.left = balanced(op(&top), operands);
            top.right = balanced(op(&top), right);
            Ok(Expression::Union(top))
        }
        other => Ok(other),
    })
}

/// Target side: turns balanced `UNION` trees back into left-deep chains.
pub(crate) fn flatten(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    transform_all(e, &|n| match n {
        Expression::Union(mut top) if is_link(&top, &top.right) && chain_len(&top) <= MAX_FLAT => {
            let children = [take(&mut top.left), take(&mut top.right)];
            let mut operands = operands(&top, children);
            let last = operands.pop().expect("a union has two operands");
            let mut it = operands.into_iter();
            let first = it.next().expect("a union has two operands");
            top.left = it.fold(first, |acc, o| plain_union(op(&top), acc, o));
            top.right = last;
            Ok(Expression::Union(top))
        }
        other => Ok(other),
    })
}

/// How many operands the chain below `top` has (see [`operands`]).
fn chain_len(top: &Union) -> usize {
    let mut n = 0;
    let mut stack = vec![&top.left, &top.right];
    while let Some(e) = stack.pop() {
        match e {
            Expression::Union(u) if is_link(top, e) => {
                stack.push(&u.left);
                stack.push(&u.right);
            }
            _ => n += 1,
        }
    }
    n
}

/// A balanced tree of plain `UNION ALL`s over `operands` (at least one), for a pass that
/// builds a chain (see the module docs).
pub(crate) fn union_all(operands: Vec<Expression>) -> Expression {
    balanced(
        Op {
            all: true,
            distinct: false,
        },
        operands,
    )
}

/// How many same-operator plain unions `top`'s left spine has, `top` included.
fn spine_len(top: &Union) -> usize {
    let mut n = 1;
    let mut left = &top.left;
    while let Expression::Union(l) = left {
        if !is_link(top, left) {
            break;
        }
        n += 1;
        left = &l.left;
    }
    n
}

/// In order, the operands of the chain below `top` made of `children`: every plain union
/// with `top`'s operator is a link of the chain and is dissolved.
fn operands(top: &Union, children: [Expression; 2]) -> Vec<Expression> {
    let mut out = Vec::new();
    let mut stack: Vec<Expression> = children.into_iter().rev().collect();
    while let Some(e) = stack.pop() {
        if is_link(top, &e) {
            let Expression::Union(mut u) = e else {
                unreachable!()
            };
            stack.push(take(&mut u.right));
            stack.push(take(&mut u.left));
        } else {
            out.push(e);
        }
    }
    out
}

/// Whether `e` is a plain union with `top`'s operator.
fn is_link(top: &Union, e: &Expression) -> bool {
    matches!(e, Expression::Union(u) if is_plain(u) && (u.all, u.distinct) == (top.all, top.distinct))
}

fn take(e: &mut Expression) -> Expression {
    std::mem::replace(e, Expression::Null(Null))
}

/// A union operator: `UNION [ALL | DISTINCT]`.
#[derive(Clone, Copy)]
struct Op {
    all: bool,
    distinct: bool,
}

/// `u`'s operator.
fn op(u: &Union) -> Op {
    Op {
        all: u.all,
        distinct: u.distinct,
    }
}

/// A balanced tree of plain unions over `operands` (at least one), with the operator `op`.
fn balanced(op: Op, mut operands: Vec<Expression>) -> Expression {
    if operands.len() == 1 {
        return operands.pop().expect("one operand");
    }
    let mid = operands.len() / 2;
    let right = operands.split_off(mid);
    crate::stack::grow(|| plain_union(op, balanced(op, operands), balanced(op, right)))
}

/// `left <op> right` with no modifiers.
fn plain_union(op: Op, left: Expression, right: Expression) -> Expression {
    Expression::Union(Box::new(Union {
        left,
        right,
        all: op.all,
        distinct: op.distinct,
        with: None,
        order_by: None,
        limit: None,
        offset: None,
        distribute_by: None,
        sort_by: None,
        cluster_by: None,
        by_name: false,
        side: None,
        kind: None,
        corresponding: false,
        strict: false,
        on_columns: Vec::new(),
    }))
}

/// A union node with nothing but its two operands and its operator.
fn is_plain(u: &Union) -> bool {
    u.with.is_none()
        && u.order_by.is_none()
        && u.limit.is_none()
        && u.offset.is_none()
        && u.distribute_by.is_none()
        && u.sort_by.is_none()
        && u.cluster_by.is_none()
        && !u.by_name
        && u.side.is_none()
        && u.kind.is_none()
        && !u.corresponding
        && !u.strict
        && u.on_columns.is_empty()
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::{duck, pg};

    fn chain(n: usize, op: &str, branch: impl Fn(usize) -> String) -> String {
        (0..n).map(branch).collect::<Vec<_>>().join(op)
    }

    #[test]
    fn long_union_chain_prints_as_written() {
        for (op, n) in [(" UNION ALL ", 600), (" UNION ", 70), (" UNION ALL ", 63)] {
            let sql = chain(n, op, |i| format!("SELECT ISNULL(a, {i}) AS n FROM #t"));
            let want = chain(n, op, |i| format!("SELECT COALESCE(a, {i}) AS n FROM t"));
            assert_eq!(duck(&sql), want);
            assert_eq!(pg(&sql), want);
        }
    }

    #[test]
    fn long_union_chain_keeps_modifiers_and_mixed_operators() {
        let tail = chain(100, " UNION ALL ", |i| format!("SELECT {i} AS n"));
        let sql = format!("SELECT a FROM t UNION {tail} ORDER BY n");
        assert_eq!(pg(&sql), sql);
        let sql = format!("WITH c AS (SELECT 1 AS n) {tail} UNION SELECT n FROM c");
        assert_eq!(duck(&sql), sql);
        let sql = format!("INSERT INTO r SELECT * FROM ({tail}) AS x");
        assert_eq!(duck(&sql), sql);
    }
}
