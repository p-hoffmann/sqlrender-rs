//! Statement containers polyglot's own T-SQL source transform does not look into.
//!
//! The source-side OHDSI passes walk the whole tree with `traversal::transform_all`, but
//! polyglot's built-in T-SQL transform (which turns `ISNULL` into `COALESCE`, `COUNT_BIG`
//! into `COUNT`, ...) uses `transform_recursive`, which skips some containers. Those are
//! handled here, first on the source side:
//!
//! - `WITH … INSERT INTO t SELECT …`: `transform_recursive` never visits `Insert.with`. [`hoist`]
//!   moves the CTEs onto the inserted query (`INSERT INTO t WITH … SELECT …`, the same
//!   statement), so every later pass reaches them; [`unhoist`] (target side) moves them back,
//!   so the output keeps SqlRender's `WITH … INSERT INTO …` form. `UPDATE` and `DELETE`
//!   carry their `WITH` where `transform_recursive` does visit it.
//! - `MERGE`: `transform_recursive` does not descend into it at all, so T-SQL inside would
//!   reach the target untranslated. It is rejected with a clear error instead.

use crate::ast::TransformCtx;
use polyglot_sql::expressions::With;
use polyglot_sql::traversal::transform_all;
use polyglot_sql::Expression;

/// Source side, first: moves `Insert.with` onto the inserted query; rejects `MERGE`.
pub(crate) fn hoist(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    transform_all(e, &|n| match n {
        Expression::Merge(_) => Err(polyglot_sql::Error::Unsupported {
            feature: "MERGE".into(),
            dialect: "OHDSI SQL translation (sqlrender-rs)".into(),
        }),
        Expression::Insert(mut ins) => {
            if let Some(with) = ins.with.take() {
                match ins.query.as_mut().and_then(query_with) {
                    Some(slot) => *slot = Some(merge(with, slot.take())),
                    None => ins.with = Some(with),
                }
            }
            Ok(Expression::Insert(ins))
        }
        other => Ok(other),
    })
}

/// Target side, first: moves the inserted query's CTEs back in front of `INSERT`.
pub(crate) fn unhoist(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    transform_all(e, &|n| match n {
        Expression::Insert(mut ins) if ins.with.is_none() => {
            if let Some(slot) = ins.query.as_mut().and_then(query_with) {
                ins.with = slot.take();
            }
            Ok(Expression::Insert(ins))
        }
        other => Ok(other),
    })
}

/// The `WITH` slot of a query expression.
fn query_with(q: &mut Expression) -> Option<&mut Option<With>> {
    match q {
        Expression::Select(s) => Some(&mut s.with),
        Expression::Union(s) => Some(&mut s.with),
        Expression::Intersect(s) => Some(&mut s.with),
        Expression::Except(s) => Some(&mut s.with),
        _ => None,
    }
}

/// `outer`'s CTEs followed by `inner`'s.
fn merge(mut outer: With, inner: Option<With>) -> With {
    if let Some(inner) = inner {
        outer.recursive |= inner.recursive;
        outer.ctes.extend(inner.ctes);
    }
    outer
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::{duck, pg};
    use crate::{translate, TargetDialect, TranslateError, TranslateOptions};

    const BOTH: [fn(&str) -> String; 2] = [duck, pg];

    #[test]
    fn with_insert_cte_is_translated() {
        let sql = "WITH c AS (SELECT 'a'+b x, IIF(a>1,1,0) w, GETDATE() g, ISNULL(a,0) n \
                   FROM #t) INSERT INTO @s.r SELECT * FROM c";
        for f in BOTH {
            assert_eq!(
                f(sql),
                "WITH c AS (SELECT 'a' || b AS x, CASE WHEN a > 1 THEN 1 ELSE 0 END AS w, \
                 CURRENT_DATE AS g, COALESCE(a, 0) AS n FROM t) INSERT INTO @s.r SELECT * FROM c"
            );
        }
        assert_eq!(
            duck("WITH c AS (SELECT DATEADD(day,1,d) y FROM #t) INSERT INTO r SELECT * FROM c"),
            "WITH c AS (SELECT (d + TO_DAYS(CAST(1 AS INTEGER))) AS y FROM t) \
             INSERT INTO r SELECT * FROM c"
        );
        assert_eq!(
            pg("WITH cte AS (SELECT COUNT_BIG(*) n FROM #cohort_rows) \
                INSERT INTO @results_schema.summary SELECT n FROM cte;"),
            "WITH cte AS (SELECT COUNT(*) AS n FROM cohort_rows) \
             INSERT INTO @results_schema.summary SELECT n FROM cte;"
        );
    }

    #[test]
    fn with_insert_union_cte_is_translated() {
        for f in BOTH {
            assert_eq!(
                f("WITH c AS (SELECT ISNULL(a,0) n FROM #t) \
                   INSERT INTO r SELECT n FROM c UNION ALL SELECT ISNULL(b,0) FROM #u"),
                "WITH c AS (SELECT COALESCE(a, 0) AS n FROM t) \
                 INSERT INTO r SELECT n FROM c UNION ALL SELECT COALESCE(b, 0) FROM u"
            );
        }
    }

    #[test]
    fn with_update_cte_is_translated() {
        for f in BOTH {
            assert_eq!(
                f("WITH c AS (SELECT ISNULL(a,1) a, 'x' + b s FROM #t) \
                   UPDATE #u SET b = c.a FROM c"),
                "WITH c AS (SELECT COALESCE(a, 1) AS a, 'x' || b AS s FROM t) \
                 UPDATE u SET b = c.a FROM c"
            );
        }
    }

    #[test]
    fn with_delete_cte_is_translated() {
        for f in BOTH {
            assert_eq!(
                f("WITH c AS (SELECT ISNULL(a,1) a, 'x' + b s FROM #t) \
                   DELETE FROM #u WHERE b IN (SELECT a FROM c)"),
                "WITH c AS (SELECT COALESCE(a, 1) AS a, 'x' || b AS s FROM t) \
                 DELETE FROM u WHERE b IN (SELECT a FROM c)"
            );
        }
    }

    #[test]
    fn aggregate_argument_is_translated() {
        assert_eq!(
            duck("SELECT STRING_AGG(ISNULL(a,'x') + 'y', ',') WITHIN GROUP (ORDER BY a) FROM t"),
            "SELECT LISTAGG(COALESCE(a, 'x') || 'y', ',' ORDER BY a) FROM t"
        );
        assert_eq!(
            pg("SELECT STRING_AGG(ISNULL(a,'x') + 'y', ',') WITHIN GROUP (ORDER BY a) FROM t"),
            "SELECT STRING_AGG(COALESCE(a, 'x') || 'y', ',' ORDER BY a) FROM t"
        );
        for f in BOTH {
            assert!(f("SELECT STRING_AGG(ISNULL(a,'x') + 'y', ',') FROM t")
                .contains("COALESCE(a, 'x') || 'y'"));
        }
    }

    #[test]
    fn merge_is_an_error() {
        for target in [TargetDialect::DuckDb, TargetDialect::PostgreSql] {
            let r = translate(
                "MERGE INTO #t USING s ON #t.a = s.a \
                 WHEN MATCHED THEN UPDATE SET b = ISNULL(s.b, 0);",
                target,
                &TranslateOptions::default(),
            );
            match r {
                Err(TranslateError::Engine(m)) => assert!(m.contains("MERGE"), "{m}"),
                other => panic!("expected Engine error, got {other:?}"),
            }
        }
    }
}
