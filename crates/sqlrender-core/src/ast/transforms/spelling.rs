//! Target side: SqlRender's spelling where polyglot's tsql → target passes add to or respell
//! the tree. Everything here is the same SQL on the target, written as SqlRender writes it.
//!
//! - A cast built with a pinned type name (see `build::cast`) gets that name back: polyglot
//!   turns `REAL` into `DOUBLE PRECISION` and `NUMERIC` into `DECIMAL` on PostgreSQL.
//! - No `NULLS FIRST` / `NULLS LAST` that polyglot added to keep SQL Server's null ordering:
//!   SqlRender keeps `ORDER BY` as written (the target's default null ordering), and OHDSI
//!   SQL is written against that. A null ordering written in the source stays:
//!   - [`mark`] (source side) tags each ordering written in the source by wrapping the
//!     ordered expression in a marker `Paren` (polyglot only adds an ordering where none is
//!     written, so untagged orderings are polyglot's).
//!   - [`strip_added_null_ordering`] (pre-target) removes untagged orderings before the
//!     target dialect's transform can move them out of `transform_recursive`'s reach (DuckDB
//!     moves a `WITHIN GROUP` ordering into the call's argument list).
//!   - [`rewrite`] removes untagged orderings the target transform added and unwraps tags.
//!   - [`unmark`] (last) unwraps any tag left anywhere, through `transform_all`.
//!   - polyglot's PostgreSQL generator still leaves out a written ordering that is
//!     PostgreSQL's default (`ASC NULLS LAST`, `DESC NULLS FIRST`); the result is the same.
//!   - `CREATE INDEX` columns cannot carry a null ordering in T-SQL, so any there was added.
//! - No `x AS x` self-aliases, which polyglot's T-SQL normalisation adds to derived-table
//!   columns (an alias written without `AS` that names its own column is a no-op as well).
//! - DuckDB, Spark, Hive and Impala: a quoted column named `@x` (`[@x]`, `"@x"`) stays a column. polyglot's DuckDB
//!   transform reads every column whose name starts with `@` as DuckDB's `@` (absolute value)
//!   operator, quoted or not, so [`shield_quoted_at_columns`] (pre-target) hides such columns
//!   as plain identifier nodes, tagged with a marker comment, and [`rewrite`] turns exactly
//!   the tagged nodes back into columns.
//! - DuckDB: `VARCHAR[(n)]` stays `VARCHAR[(n)]`; polyglot prints `TEXT[(n)]`, an alias.

use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use polyglot_sql::dialects::transform_recursive;
use polyglot_sql::expressions::{Alias, AlterTableAction, Column, DataType, Null, Paren};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::Expression;

/// The comment on a marker `Paren` around an ordered expression whose null ordering was
/// written in the source. The marker never reaches the generator: [`unmark`] removes it.
pub(super) const NULLS_MARK: &str = "ohdsi:written-nulls";

/// The trailing comment on an identifier node that [`shield_quoted_at_columns`] made from a
/// column; only such nodes become columns again in [`rewrite`], which removes the marker.
pub(super) const SHIELD_MARK: &str = "ohdsi:shielded-at";

/// Prefix of the trailing comment [`shield_pinned_casts`] puts on a cast with a pinned type
/// name (followed by the name); [`rewrite`] reads it back and removes it.
pub(super) const PIN_MARK: &str = "ohdsi:pinned-type:";

/// SQLite, a source pass after every pass that builds casts: a cast's pinned type name (see
/// `build::cast`) is also kept as a trailing comment [`PIN_MARK`]`<name>`. polyglot's
/// tsql → SQLite normalisation types the whole statement when it has a division
/// (`cast_division_to_real`), which overwrites the pin in `inferred_type` with the cast's type
/// as polyglot may have respelled it (`numeric` becomes `DECIMAL`); comments it leaves alone.
pub(crate) fn shield_pinned_casts(
    e: Expression,
    _ctx: &TransformCtx,
) -> polyglot_sql::Result<Expression> {
    transform_all(e, &|n| {
        Ok(match n {
            Expression::Cast(mut c) => {
                if let Some(DataType::Custom { name }) = &c.inferred_type {
                    let mark = format!("{PIN_MARK}{name}");
                    c.trailing_comments.push(mark);
                }
                Expression::Cast(c)
            }
            other => other,
        })
    })
}

/// Source side: tags every `ORDER BY` item with a written null ordering.
///
/// Orderings live in `OrderBy` lists, which only `transform_recursive` hands to the closure as
/// `Expression::Ordered` (the generated visitor of `transform_all` sees only their children).
pub(crate) fn mark(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    transform_recursive(e, &|n| {
        Ok(match n {
            Expression::Ordered(mut o) if o.nulls_first.is_some() && !is_marked(&o.this) => {
                let this = std::mem::replace(&mut o.this, Expression::Null(Null));
                o.this = Expression::Paren(Box::new(Paren {
                    this,
                    trailing_comments: vec![NULLS_MARK.to_string()],
                }));
                Expression::Ordered(o)
            }
            other => other,
        })
    })
}

/// Pre-target for DuckDB and TrexDB, source for Spark, Hive and Impala: a quoted `@x` column
/// becomes an identifier node until [`rewrite`] (polyglot's T-SQL to Spark normalisation makes
/// any `@x` column a `${x}` parameter).
pub(crate) fn shield_quoted_at_columns(
    e: Expression,
    ctx: &TransformCtx,
) -> polyglot_sql::Result<Expression> {
    if !matches!(
        ctx.target,
        TargetDialect::DuckDb
            | TargetDialect::TrexDb
            | TargetDialect::Spark
            | TargetDialect::Hive
            | TargetDialect::Impala
    ) {
        return Ok(e);
    }
    transform_all(e, &|n| {
        Ok(match n {
            Expression::Column(c)
                if c.table.is_none() && c.name.quoted && c.name.name.starts_with('@') =>
            {
                let mut name = c.name;
                name.trailing_comments.push(SHIELD_MARK.to_string());
                Expression::Identifier(name)
            }
            other => other,
        })
    })
}

/// Pre-target: drops every null ordering not written in the source.
pub(crate) fn strip_added_null_ordering(
    e: Expression,
    _ctx: &TransformCtx,
) -> polyglot_sql::Result<Expression> {
    transform_recursive(e, &|n| {
        Ok(match n {
            Expression::Ordered(mut o) => {
                if !is_marked(&o.this) {
                    o.nulls_first = None;
                }
                Expression::Ordered(o)
            }
            other => other,
        })
    })
}

/// Last: removes every marker, wherever the target transform moved it.
pub(crate) fn unmark(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    transform_all(e, &|n| Ok(unwrap_marker(n)))
}

fn is_marked(e: &Expression) -> bool {
    matches!(e, Expression::Paren(p) if p.trailing_comments.len() == 1 && p.trailing_comments[0] == NULLS_MARK)
}

fn unwrap_marker(e: Expression) -> Expression {
    match e {
        Expression::Paren(p) if is_marked(&Expression::Paren(p.clone())) => p.this,
        other => other,
    }
}

pub(crate) fn rewrite(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let duck = matches!(ctx.target, TargetDialect::DuckDb | TargetDialect::TrexDb);
    // Orderings: through `transform_recursive`, which presents `OrderBy` items as
    // `Expression::Ordered` (see [`mark`]).
    let e = transform_recursive(e, &|n| {
        Ok(match n {
            Expression::Ordered(mut o) => {
                if is_marked(&o.this) {
                    o.this = unwrap_marker(o.this);
                } else {
                    o.nulls_first = None;
                }
                Expression::Ordered(o)
            }
            other => other,
        })
    })?;
    transform_all(e, &|n| {
        Ok(match n {
            Expression::Cast(mut c) => {
                if let Some(i) = c
                    .trailing_comments
                    .iter()
                    .position(|t| t.starts_with(PIN_MARK))
                {
                    let name = c.trailing_comments.remove(i)[PIN_MARK.len()..].to_string();
                    c.inferred_type = Some(DataType::Custom { name });
                }
                if let Some(pinned @ DataType::Custom { .. }) = &c.inferred_type {
                    c.to = pinned.clone();
                } else if duck {
                    duck_varchar(&mut c.to);
                }
                Expression::Cast(c)
            }
            Expression::CreateIndex(mut c) => {
                for col in &mut c.columns {
                    col.nulls_first = None;
                }
                Expression::CreateIndex(c)
            }
            Expression::Alias(a) if is_self_alias(&a) => a.this,
            // Undoes `shield_quoted_at_columns`, and only that.
            Expression::Identifier(mut name)
                if name.trailing_comments.last().map(String::as_str) == Some(SHIELD_MARK) =>
            {
                name.trailing_comments.pop();
                Expression::Column(Box::new(Column {
                    name,
                    table: None,
                    join_mark: false,
                    trailing_comments: Vec::new(),
                    span: None,
                    inferred_type: None,
                }))
            }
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
    use crate::ast::TransformCtx;
    use crate::dialect::TargetDialect;
    use polyglot_sql::expressions::Identifier;
    use polyglot_sql::Expression;

    fn ctx(target: TargetDialect) -> TransformCtx {
        TransformCtx {
            session_id: "abcdefgh".into(),
            temp_prefix: String::new(),
            target,
            statement: String::new(),
            hints: Vec::new(),
            terminated: false,
            fragment: false,
        }
    }

    #[test]
    fn quoted_at_restore_only_where_shielded() {
        // An identifier node `"@x"` that `shield_quoted_at_columns` did not make stays one, on
        // every target.
        for t in [TargetDialect::PostgreSql, TargetDialect::DuckDb] {
            let ident = Expression::Identifier(Identifier::quoted("@x"));
            let out = super::rewrite(ident.clone(), &ctx(t)).unwrap();
            assert_eq!(out, ident, "{}", t.name());
        }
        // A shielded column comes back as the same column, with no marker left behind.
        let col = Expression::boxed_column(polyglot_sql::expressions::Column {
            name: Identifier::quoted("@x"),
            table: None,
            join_mark: false,
            trailing_comments: Vec::new(),
            span: None,
            inferred_type: None,
        });
        let c = ctx(TargetDialect::DuckDb);
        let shielded = super::shield_quoted_at_columns(col.clone(), &c).unwrap();
        assert!(matches!(shielded, Expression::Identifier(_)));
        assert_eq!(super::rewrite(shielded, &c).unwrap(), col);
        // End to end the quoted column survives on both targets.
        assert_eq!(duck("SELECT [@x] FROM t"), "SELECT \"@x\" FROM t");
        assert_eq!(pg("SELECT [@x] FROM t"), "SELECT \"@x\" FROM t");
    }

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
        // polyglot adds `NULLS FIRST` here to keep SQL Server's ordering.
        assert_eq!(
            pg("SELECT a FROM t ORDER BY a"),
            "SELECT a FROM t ORDER BY a"
        );
    }

    #[test]
    fn written_null_ordering_stays() {
        assert_eq!(
            duck("SELECT a FROM t ORDER BY a NULLS FIRST"),
            "SELECT a FROM t ORDER BY a NULLS FIRST"
        );
        assert_eq!(
            pg("SELECT a FROM t ORDER BY a NULLS FIRST"),
            "SELECT a FROM t ORDER BY a NULLS FIRST"
        );
        assert_eq!(
            pg("SELECT a FROM t ORDER BY a DESC NULLS LAST, b DESC"),
            "SELECT a FROM t ORDER BY a DESC NULLS LAST, b DESC"
        );
        assert_eq!(
            duck("SELECT a FROM t ORDER BY a ASC NULLS LAST"),
            "SELECT a FROM t ORDER BY a ASC NULLS LAST"
        );
        // polyglot's PostgreSQL generator leaves out the ordering PostgreSQL uses anyway.
        assert_eq!(
            pg("SELECT a FROM t ORDER BY a ASC NULLS LAST"),
            "SELECT a FROM t ORDER BY a ASC"
        );
    }

    #[test]
    fn written_null_ordering_inside_within_group() {
        for f in [duck, pg] {
            for sql in [
                "SELECT STRING_AGG(a, ',') WITHIN GROUP (ORDER BY a NULLS FIRST) FROM t",
                "SELECT PERCENTILE_CONT(0.5) WITHIN GROUP (ORDER BY a NULLS FIRST) OVER () FROM t",
            ] {
                let out = f(sql);
                assert!(out.contains("ORDER BY a NULLS FIRST"), "{sql} -> {out}");
                assert!(!out.contains("(a)"), "{sql} -> {out}");
            }
        }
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
