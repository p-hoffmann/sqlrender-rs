//! Data types (source side).
//!
//! - `[N]VARCHAR(MAX)` → `TEXT` (polyglot passes `VARCHAR(MAX)` through, which neither DuckDB
//!   nor PostgreSQL accepts).
//! - A string literal selected as a column of a CTE becomes `CAST('…' AS TEXT)`: PostgreSQL
//!   otherwise types such a column `unknown`. SqlRender's rule is
//!   `WITH @cte AS (SELECT @s1 '@literal' @s2)`.

use super::build::{cast, named_type, string_value};
use crate::ast::TransformCtx;
use polyglot_sql::expressions::{AlterTableAction, DataType, Null, With};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::Expression;

pub(crate) fn rewrite(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    transform_all(e, &|n| {
        Ok(match n {
            Expression::Cast(c) if is_varchar_max(&c.to) => cast(c.this, named_type("TEXT")),
            Expression::DataType(mut t) => {
                varchar_max(&mut t);
                Expression::DataType(t)
            }
            Expression::CreateTable(mut c) => {
                for col in &mut c.columns {
                    varchar_max(&mut col.data_type);
                }
                Expression::CreateTable(c)
            }
            Expression::AlterTable(mut a) => {
                for action in &mut a.actions {
                    if let AlterTableAction::AddColumn { column, .. } = action {
                        varchar_max(&mut column.data_type);
                    }
                }
                Expression::AlterTable(a)
            }
            Expression::Select(mut q) => {
                ctes(&mut q.with);
                Expression::Select(q)
            }
            Expression::Union(mut q) => {
                ctes(&mut q.with);
                Expression::Union(q)
            }
            Expression::Intersect(mut q) => {
                ctes(&mut q.with);
                Expression::Intersect(q)
            }
            Expression::Except(mut q) => {
                ctes(&mut q.with);
                Expression::Except(q)
            }
            Expression::Insert(mut q) => {
                ctes(&mut q.with);
                Expression::Insert(q)
            }
            Expression::Update(mut q) => {
                ctes(&mut q.with);
                Expression::Update(q)
            }
            Expression::Delete(mut q) => {
                ctes(&mut q.with);
                Expression::Delete(q)
            }
            other => other,
        })
    })
}

/// `t` as T-SQL writes it, for a target whose types stay as written: polyglot's own `Int`
/// prints `INTEGER` for `INT`, `FLOAT` for `REAL` and `VARCHAR(MAX)` for `TEXT` through its
/// T-SQL generator, so those are spelled out here; `NUMERIC` and `NTEXT`, which polyglot parses
/// as `DECIMAL` and `TEXT`, keep that name. `None`: the type has no T-SQL spelling.
pub(super) fn as_written(t: &DataType) -> Option<String> {
    let len = |l: &Option<u32>| l.map(|n| format!("({n})")).unwrap_or_default();
    Some(match t {
        DataType::Custom { name } => name.clone(),
        DataType::VarChar { .. } if is_varchar_max(t) => {
            polyglot_sql::generate_data_type(t, polyglot_sql::DialectType::TSQL).ok()?
        }
        DataType::Text => "TEXT".to_string(),
        DataType::Bit { length } => format!("BIT{}", len(length)),
        DataType::Date => "DATE".to_string(),
        DataType::Boolean => "BOOLEAN".to_string(),
        DataType::TinyInt { length } => format!("TINYINT{}", len(length)),
        DataType::SmallInt { length } => format!("SMALLINT{}", len(length)),
        DataType::Int {
            length,
            integer_spelling,
        } => {
            let word = if *integer_spelling { "INTEGER" } else { "INT" };
            format!("{word}{}", len(length))
        }
        DataType::BigInt { length } => format!("BIGINT{}", len(length)),
        DataType::Float {
            real_spelling: true,
            ..
        } => "REAL".to_string(),
        DataType::Float { precision, .. } => format!("FLOAT{}", len(precision)),
        DataType::Decimal { precision, scale } => match (precision, scale) {
            (Some(p), Some(s)) => format!("DECIMAL({p},{s})"),
            (Some(p), None) => format!("DECIMAL({p})"),
            _ => "DECIMAL".to_string(),
        },
        DataType::Char { length } => format!("CHAR{}", len(length)),
        DataType::VarChar { length, .. } => format!("VARCHAR{}", len(length)),
        ty => polyglot_sql::generate_data_type(ty, polyglot_sql::DialectType::TSQL).ok()?,
    })
}

/// polyglot's T-SQL parser reads `[N]VARCHAR(MAX)` as `TEXT`, and its T-SQL normalisation
/// turns `TEXT` back into `VARCHAR(MAX)` before the target sees it; a type named `TEXT`
/// passes through.
pub(super) fn is_varchar_max(t: &DataType) -> bool {
    match t {
        DataType::Text => true,
        DataType::Custom { name } => {
            let upper = name.to_ascii_uppercase().replace(' ', "");
            upper == "VARCHAR(MAX)" || upper == "NVARCHAR(MAX)"
        }
        _ => false,
    }
}

fn varchar_max(t: &mut DataType) {
    if is_varchar_max(t) {
        *t = named_type("TEXT");
    }
}

fn ctes(with: &mut Option<With>) {
    cte_literals_as(with, "TEXT");
}

/// String literals selected as columns of the CTEs of `with` become `CAST('…' AS <ty>)`
/// (SqlRender's `WITH @cte AS (SELECT @s1 '@literal' @s2)` rows).
pub(super) fn cte_literals_as(with: &mut Option<With>, ty: &str) {
    for cte in with.iter_mut().flat_map(|w| w.ctes.iter_mut()) {
        literal_columns_as(&mut cte.this, ty);
    }
}

/// String literals selected as columns of `query` (every branch of a set operation).
fn literal_columns_as(query: &mut Expression, ty: &str) {
    // One level per set operation or parenthesis.
    crate::stack::grow(|| match query {
        Expression::Select(s) => {
            for item in &mut s.expressions {
                let slot = match item {
                    Expression::Alias(a) => &mut a.this,
                    other => other,
                };
                if string_value(slot).is_some() {
                    let lit = std::mem::replace(slot, Expression::Null(Null));
                    *slot = cast(lit, named_type(ty));
                }
            }
        }
        Expression::Union(u) => {
            literal_columns_as(&mut u.left, ty);
            literal_columns_as(&mut u.right, ty);
        }
        Expression::Intersect(i) => {
            literal_columns_as(&mut i.left, ty);
            literal_columns_as(&mut i.right, ty);
        }
        Expression::Except(e) => {
            literal_columns_as(&mut e.left, ty);
            literal_columns_as(&mut e.right, ty);
        }
        Expression::Paren(p) => literal_columns_as(&mut p.this, ty),
        _ => {}
    })
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::{duck, pg};

    #[test]
    fn varchar_max_is_text() {
        assert_eq!(
            pg("SELECT CAST(a AS VARCHAR(MAX)), CAST(b AS NVARCHAR(MAX)) FROM t"),
            "SELECT CAST(a AS TEXT), CAST(b AS TEXT) FROM t"
        );
        assert_eq!(
            duck("CREATE TABLE t (a VARCHAR(MAX), b INT)"),
            "CREATE TABLE t (a TEXT, b INT)"
        );
        assert_eq!(
            pg("ALTER TABLE t ADD a NVARCHAR(MAX)"),
            "ALTER TABLE t ADD COLUMN a TEXT"
        );
    }

    #[test]
    fn cte_string_literal_columns_are_text() {
        assert_eq!(
            pg("WITH e AS (SELECT 'my literal', col1 FROM t) SELECT * FROM e"),
            "WITH e AS (SELECT CAST('my literal' AS TEXT), col1 FROM t) SELECT * FROM e"
        );
        assert_eq!(
            pg("WITH a AS (SELECT * FROM t UNION ALL SELECT 'x' AS d) INSERT INTO m SELECT * FROM a"),
            "WITH a AS (SELECT * FROM t UNION ALL SELECT CAST('x' AS TEXT) AS d) \
             INSERT INTO m SELECT * FROM a"
        );
        // Literals elsewhere stay.
        assert_eq!(
            pg("WITH e AS (SELECT a FROM t WHERE b = 'x') SELECT 'y' FROM e"),
            "WITH e AS (SELECT a FROM t WHERE b = 'x') SELECT 'y' FROM e"
        );
    }

    /// T-SQL `FLOAT` is `FLOAT(53)`, an 8-byte double; `FLOAT(1..24)` and `REAL` are 4-byte.
    /// Each target keeps that width, in SqlRender's spelling where it has one (PostgreSQL's
    /// and DuckDB's `FLOAT` / `REAL` are single precision).
    #[test]
    fn float_is_double_precision() {
        use crate::ast::transforms::test_util::tr;
        use crate::TargetDialect as T;
        let create = "CREATE TABLE #t (a FLOAT, b FLOAT(53), c REAL, d FLOAT(24))";
        let select = "SELECT CAST(x AS FLOAT) FROM t";
        let cases: &[(T, &str, &str)] = &[
            (
                T::PostgreSql,
                "CREATE TEMPORARY TABLE t (a DOUBLE PRECISION, b DOUBLE PRECISION, c REAL, d REAL)",
                "SELECT CAST(x AS DOUBLE PRECISION) FROM t",
            ),
            (
                T::DuckDb,
                "CREATE TEMPORARY TABLE t (a DOUBLE, b DOUBLE, c REAL, d REAL)",
                "SELECT CAST(x AS DOUBLE) FROM t",
            ),
            (
                T::TrexDb,
                "CREATE TEMPORARY TABLE t (a DOUBLE, b DOUBLE, c REAL, d REAL)",
                "SELECT CAST(x AS DOUBLE) FROM t",
            ),
            (
                T::Redshift,
                "CREATE TABLE #t (a FLOAT, b FLOAT, c REAL, d REAL)",
                "SELECT CAST(x AS FLOAT) FROM t",
            ),
            (
                T::Snowflake,
                "CREATE TEMPORARY TABLE t (a FLOAT, b FLOAT, c REAL, d REAL)",
                "SELECT CAST(x AS FLOAT) FROM t",
            ),
            (
                T::Oracle,
                "CREATE TABLE abcdefght (a FLOAT, b FLOAT(53), c REAL, d FLOAT(24))",
                "SELECT CAST(x AS FLOAT) FROM t",
            ),
            (
                T::Spark,
                "CREATE TABLE abcdefght (a DOUBLE, b DOUBLE, c FLOAT, d FLOAT)",
                "SELECT CAST(x AS DOUBLE) FROM t",
            ),
            (
                T::BigQuery,
                "CREATE TABLE abcdefght (a FLOAT64, b FLOAT64, c FLOAT64, d FLOAT64)",
                "SELECT CAST(x AS float64) FROM t",
            ),
            (
                T::Sqlite,
                "CREATE TEMP TABLE t (a REAL, b REAL, c REAL, d REAL)",
                "SELECT CAST(x AS REAL) FROM t",
            ),
        ];
        let mut wrong = Vec::new();
        for (target, want_create, want_select) in cases {
            for (sql, want) in [(create, want_create), (select, want_select)] {
                let got = tr(sql, *target);
                if got != *want {
                    wrong.push(format!("{target:?}: {sql}\n  want {want}\n  got  {got}"));
                }
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    }
}
