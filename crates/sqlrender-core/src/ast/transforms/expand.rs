//! Statement expansion: one T-SQL statement that the target needs as several.
//!
//! A transform maps one tree to one tree, so this runs before translation, on the parsed
//! statement: each part is printed back as T-SQL and translated on its own, and the parts
//! are joined with `; ` as SqlRender's replacement does.
//!
//! - DuckDB: `ALTER TABLE t ADD a INT, b INT` → `ALTER TABLE t ADD a INT; ALTER TABLE t ADD b
//!   INT` (DuckDB allows one change per `ALTER TABLE`).

use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use polyglot_sql::expressions::AlterTableAction;
use polyglot_sql::Expression;

/// Separator between the translated parts of an expanded statement.
pub(crate) const PART_SEPARATOR: &str = "; ";

/// The T-SQL parts `stmt` expands into for `ctx.target`, or `None` to translate it as is.
pub(crate) fn expand(stmt: &str, ctx: &TransformCtx) -> Option<Vec<String>> {
    if !matches!(ctx.target, TargetDialect::DuckDb | TargetDialect::TrexDb) {
        return None;
    }
    // Only ALTER TABLE expands; skip the extra parse for everything else.
    let head = stmt.trim_start().get(..5)?;
    if !head.eq_ignore_ascii_case("ALTER") {
        return None;
    }
    let mut parsed = polyglot_sql::parse_by_name(stmt, "tsql").ok()?;
    if parsed.len() != 1 {
        return None;
    }
    let Expression::AlterTable(alter) = parsed.remove(0) else {
        return None;
    };
    let all_add_column = alter
        .actions
        .iter()
        .all(|a| matches!(a, AlterTableAction::AddColumn { .. }));
    if alter.actions.len() < 2 || !all_add_column {
        return None;
    }
    alter
        .actions
        .iter()
        .map(|action| {
            let mut one = alter.clone();
            one.actions = vec![action.clone()];
            polyglot_sql::generate_by_name(&Expression::AlterTable(one), "tsql").ok()
        })
        .collect()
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
    fn postgresql_alter_table_keeps_all_adds() {
        assert_eq!(
            pg("ALTER TABLE t ADD a INT, b INT"),
            "ALTER TABLE t ADD COLUMN a INT, ADD COLUMN b INT"
        );
    }
}
