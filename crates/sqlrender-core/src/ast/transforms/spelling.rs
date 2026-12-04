//! Target side: SqlRender's spelling where polyglot's tsql → target passes add to or respell
//! the tree. Everything here is the same SQL on the target, written as SqlRender writes it.
//!
//! - A cast built with a pinned type name (see `build::cast`) gets that name back: polyglot
//!   turns `REAL` into `DOUBLE PRECISION` and `NUMERIC` into `DECIMAL` on PostgreSQL.
//! - No `NULLS FIRST` / `NULLS LAST`. T-SQL has no such syntax, so every one in the tree was
//!   added by polyglot to keep SQL Server's null ordering; SqlRender keeps `ORDER BY` as
//!   written (the target's default null ordering), and OHDSI SQL is written against that.
//! - No `x AS x` self-aliases, which polyglot's T-SQL normalisation adds to derived-table
//!   columns (an alias written without `AS` that names its own column is a no-op as well).
//! - DuckDB: `VARCHAR[(n)]` stays `VARCHAR[(n)]`; polyglot prints `TEXT[(n)]`, an alias.

use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use polyglot_sql::dialects::transform_recursive;
use polyglot_sql::expressions::{Alias, AlterTableAction, DataType};
use polyglot_sql::Expression;

pub(crate) fn rewrite(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let duck = matches!(ctx.target, TargetDialect::DuckDb | TargetDialect::TrexDb);
    transform_recursive(e, &|n| {
        Ok(match n {
            Expression::Cast(mut c) => {
                if let Some(pinned @ DataType::Custom { .. }) = &c.inferred_type {
                    c.to = pinned.clone();
                } else if duck {
                    duck_varchar(&mut c.to);
                }
                Expression::Cast(c)
            }
            Expression::Ordered(mut o) => {
                o.nulls_first = None;
                Expression::Ordered(o)
            }
            Expression::CreateIndex(mut c) => {
                for col in &mut c.columns {
                    col.nulls_first = None;
                }
                Expression::CreateIndex(c)
            }
            Expression::Alias(a) if is_self_alias(&a) => a.this,
            Expression::CreateTable(mut c) if duck => {
                for col in &mut c.columns {
                    duck_varchar(&mut col.data_type);
                }
                Expression::CreateTable(c)
            }
            Expression::AlterTable(mut a) if duck => {
                for action in &mut a.actions {
                    if let AlterTableAction::AddColumn { column, .. } = action {
                        duck_varchar(&mut column.data_type);
                    }
                }
                Expression::AlterTable(a)
            }
            other => other,
        })
    })
}

/// `c AS c` with no `AS` written in the source.
fn is_self_alias(a: &Alias) -> bool {
    !a.alias_explicit_as
        && a.column_aliases.is_empty()
        && matches!(&a.this, Expression::Column(c)
            if c.name.name == a.alias.name && c.name.quoted == a.alias.quoted)
}

fn duck_varchar(t: &mut DataType) {
    if let DataType::VarChar { length, .. } = t {
        let name = match length {
            Some(n) => format!("VARCHAR({n})"),
            None => "VARCHAR".to_string(),
        };
        *t = DataType::Custom { name };
    }
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::{duck, pg};

    #[test]
    fn pinned_cast_types_keep_their_spelling() {
        assert_eq!(
            pg("SELECT LOG(n) FROM t"),
            "SELECT LN(CAST((n) AS REAL)) FROM t"
        );
        assert_eq!(
            pg("SELECT LOG10(n) FROM t"),
            "SELECT LOG(10, CAST((n) AS NUMERIC)) FROM t"
        );
    }

    #[test]
    fn order_by_keeps_target_null_ordering() {
        assert_eq!(
            duck("SELECT a FROM t ORDER BY a, b DESC"),
            "SELECT a FROM t ORDER BY a, b DESC"
        );
        assert_eq!(
            pg("SELECT ROW_NUMBER() OVER (ORDER BY RAND()) AS rn FROM t"),
            "SELECT ROW_NUMBER() OVER (ORDER BY RANDOM()) AS rn FROM t"
        );
        assert_eq!(pg("CREATE INDEX i ON t (a)"), "CREATE INDEX i ON t(a)");
    }

    #[test]
    fn no_self_aliases_in_derived_tables() {
        assert_eq!(
            pg("SELECT a FROM (SELECT a, b AS c FROM t) x"),
            "SELECT a FROM (SELECT a, b AS c FROM t) AS x"
        );
        // An explicit `a AS a` is kept.
        assert_eq!(
            pg("SELECT a FROM (SELECT a AS a FROM t) x"),
            "SELECT a FROM (SELECT a AS a FROM t) AS x"
        );
    }

    #[test]
    fn duckdb_keeps_varchar() {
        assert_eq!(
            duck("SELECT CAST(a AS VARCHAR), CAST(b AS VARCHAR(10))"),
            "SELECT CAST(a AS VARCHAR), CAST(b AS VARCHAR(10))"
        );
        assert_eq!(
            duck("CREATE TABLE t (a VARCHAR(255))"),
            "CREATE TABLE t (a VARCHAR(255))"
        );
        assert_eq!(
            duck("ALTER TABLE t ADD c VARCHAR(255)"),
            "ALTER TABLE t ADD c VARCHAR(255)"
        );
    }
}
