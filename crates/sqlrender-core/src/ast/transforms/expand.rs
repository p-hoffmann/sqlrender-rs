//! Statement expansion: one T-SQL statement that the target needs as several.
//!
//! A transform maps one tree to one tree, so this runs before translation, on the parsed
//! statement: each part is generated from the parse tree as T-SQL and translated on its own
//! (parts are not expanded again), and the parts are joined with the expansion's separator,
//! as SqlRender's replacement does.
//!
//! - DuckDB, SQLite and Redshift: `ALTER TABLE t ADD a INT, b INT` → `ALTER TABLE t ADD a INT;
//!   ALTER TABLE t ADD b INT` (all three allow one added column per `ALTER TABLE`).
//! - DuckDB, PostgreSQL and SQLite (only these): `[WITH …] SELECT … INTO #t FROM …` (also with the `INTO` in the
//!   first branch of a `UNION`) is followed by `UPDATE STATISTICS #t`, which becomes
//!   `ANALYZE t`: SqlRender analyzes every temp table it creates from a query
//!   (`…;\nANALYZE t`). Only temp tables, and only queries with a `FROM`, as in SqlRender's
//!   patterns.

use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use polyglot_sql::expressions::AlterTableAction;
use polyglot_sql::Expression;

/// The T-SQL statements one statement expands into, and how their translations are joined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Expansion {
    pub parts: Vec<String>,
    pub separator: &'static str,
}

/// The expansion of `stmt` for `ctx.target`, or `None` to translate it as is.
pub(crate) fn expand(stmt: &str, ctx: &TransformCtx) -> Option<Expansion> {
    let head = stmt.trim_start();
    if head
        .get(..5)
        .is_some_and(|h| h.eq_ignore_ascii_case("ALTER"))
    {
        return alter_table_adds(stmt, ctx.target);
    }
    if !matches!(
        ctx.target,
        TargetDialect::DuckDb
            | TargetDialect::TrexDb
            | TargetDialect::PostgreSql
            | TargetDialect::Sqlite
            | TargetDialect::SqliteExtended
    ) {
        return None;
    }
    analyze_temp_table(stmt, ctx.target)
}

/// DuckDB, SQLite and Redshift: one `ALTER TABLE … ADD` per added column.
fn alter_table_adds(stmt: &str, target: TargetDialect) -> Option<Expansion> {
    if !matches!(
        target,
        TargetDialect::DuckDb
            | TargetDialect::TrexDb
            | TargetDialect::Sqlite
            | TargetDialect::SqliteExtended
            | TargetDialect::Redshift
    ) {
        return None;
    }
    let Expression::AlterTable(alter) = parse_one(stmt)? else {
        return None;
    };
    let all_add_column = alter
        .actions
        .iter()
        .all(|a| matches!(a, AlterTableAction::AddColumn { .. }));
    if alter.actions.len() < 2 || !all_add_column {
        return None;
    }
    let parts = alter
        .actions
        .iter()
        .map(|action| {
            let mut one = alter.clone();
            one.actions = vec![action.clone()];
            // `INT` as written: polyglot's T-SQL generator prints `INTEGER`, which the part
            // would then keep.
            let one = super::tsql::int_as_written(Expression::AlterTable(one)).ok()?;
            tsql(&one)
        })
        .collect::<Option<_>>()?;
    Some(Expansion {
        parts,
        separator: "; ",
    })
}

/// `SELECT … INTO #t FROM …` followed by `UPDATE STATISTICS #t` (→ `ANALYZE t`).
///
/// SQLite: `ANALYZE t`, not `temp.t` as a used temp table is written (SqlRender's pattern
/// names the table as created).
fn analyze_temp_table(stmt: &str, target: TargetDialect) -> Option<Expansion> {
    // Skip the extra parse unless the text can hold `INTO #…`.
    if !stmt.contains('#') || !stmt.to_ascii_uppercase().contains("INTO") {
        return None;
    }
    let mut parsed = parse_one(stmt)?;
    let select = super::statements::leftmost_select(match &mut parsed {
        // `WITH … SELECT` keeps its `WITH` on the select; a set operation has the `INTO`
        // in its first branch.
        e @ (Expression::Select(_)
        | Expression::Union(_)
        | Expression::Intersect(_)
        | Expression::Except(_)) => e,
        _ => return None,
    })?;
    let into = select.into.as_ref()?;
    let Expression::Table(table) = &into.this else {
        return None;
    };
    if select.from.is_none() || !super::temp_tables::is_temp(&table.name) {
        return None;
    }
    let mut table = into.this.clone();
    if matches!(
        target,
        TargetDialect::Sqlite | TargetDialect::SqliteExtended
    ) {
        if let Expression::Table(t) = &mut table {
            t.name.name = t.name.name.trim_start_matches('#').to_string();
        }
    }
    let analyze = format!("UPDATE STATISTICS {}", tsql(&table)?);
    Some(Expansion {
        parts: vec![stmt.to_string(), analyze],
        separator: ";\n",
    })
}

/// `stmt` parsed as exactly one T-SQL statement.
fn parse_one(stmt: &str) -> Option<Expression> {
    let mut parsed = crate::ast::parse(stmt, "tsql").ok()?;
    (parsed.len() == 1).then(|| parsed.remove(0))
}

fn tsql(e: &Expression) -> Option<String> {
    polyglot_sql::generate_by_name(e, "tsql").ok()
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::{duck, pg};

    #[test]
    fn duckdb_alter_table_adds_one_column_per_statement() {
        assert_eq!(
            duck("ALTER TABLE my_table ADD a INT, b INT, c VARCHAR(255);"),
            "ALTER TABLE my_table ADD a INT; ALTER TABLE my_table ADD b INT; \
             ALTER TABLE my_table ADD c VARCHAR(255);"
        );
        assert_eq!(duck("ALTER TABLE t ADD a INT"), "ALTER TABLE t ADD a INT");
    }

    #[test]
    fn select_into_temp_table_is_analyzed() {
        for (tr, name) in [(duck as fn(&str) -> String, "duckdb"), (pg, "postgresql")] {
            assert_eq!(
                tr("SELECT a INTO #x FROM t;"),
                "CREATE TEMPORARY TABLE x AS SELECT a FROM t;\nANALYZE x;",
                "{name}"
            );
            assert_eq!(
                tr("WITH c AS (SELECT a FROM t) SELECT a INTO #x FROM c"),
                "CREATE TEMPORARY TABLE x AS WITH c AS (SELECT a FROM t) SELECT a FROM c;\n\
                 ANALYZE x",
                "{name}"
            );
            assert_eq!(
                tr("SELECT a INTO #x FROM t UNION SELECT b FROM u;"),
                "CREATE TEMPORARY TABLE x AS SELECT a FROM t UNION SELECT b FROM u;\nANALYZE x;",
                "{name}"
            );
            // Only temp tables, and only from a FROM (as SqlRender's patterns).
            assert_eq!(
                tr("SELECT a INTO x FROM t;"),
                "CREATE TABLE x AS SELECT a FROM t;",
                "{name}"
            );
            assert_eq!(
                tr("SELECT 1 AS a INTO #x;"),
                "CREATE TEMPORARY TABLE x AS SELECT 1 AS a;",
                "{name}"
            );
        }
    }

    #[test]
    fn postgresql_alter_table_keeps_all_adds() {
        assert_eq!(
            pg("ALTER TABLE t ADD a INT, b INT"),
            "ALTER TABLE t ADD COLUMN a INT, ADD COLUMN b INT"
        );
    }
}
