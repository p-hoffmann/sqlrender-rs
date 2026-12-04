//! T-SQL temp tables (source side). DuckDB and PostgreSQL have real temp tables, so SqlRender
//! just drops the `#`: `#name` → `name`, with `CREATE TABLE #t` / `SELECT ... INTO #t`
//! becoming temporary. Only identifiers are touched; string literals such as `'#x'` are not.

use crate::ast::TransformCtx;
use polyglot_sql::expressions::{Identifier, TableRef};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::Expression;

pub(crate) fn rewrite(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    // Children are rewritten before their parents, so mark temp targets in a first pass,
    // while the `#` is still there.
    let e = transform_all(e, &|n| match n {
        Expression::CreateTable(mut c) => {
            c.temporary |= is_temp(&c.name.name);
            Ok(Expression::CreateTable(c))
        }
        Expression::Select(mut s) => {
            if let Some(into) = s.into.as_mut() {
                if matches!(&into.this, Expression::Table(t) if is_temp(&t.name)) {
                    into.temporary = true;
                }
            }
            Ok(Expression::Select(s))
        }
        other => Ok(other),
    })?;
    rename(e, &strip, &strip_stage)
}

/// Applies `ident` to every table name and column qualifier in `e`, and `stage` to the text of
/// every parameter-led name (`@schema.#t`, see [`strip_stage`]). Only identifiers are
/// touched; string literals are not.
pub(crate) fn rename(
    e: Expression,
    ident: &dyn Fn(&mut Identifier),
    stage: &dyn Fn(&mut String),
) -> polyglot_sql::Result<Expression> {
    rename_tables(e, &|t: &mut TableRef| ident(&mut t.name), ident, stage)
}

/// Like [`rename`], with `table` applied to every whole table reference (name and
/// qualifiers) and `ident` only to column qualifiers.
pub(crate) fn rename_tables(
    e: Expression,
    table: &dyn Fn(&mut TableRef),
    ident: &dyn Fn(&mut Identifier),
    stage: &dyn Fn(&mut String),
) -> polyglot_sql::Result<Expression> {
    let name_ref = table;
    transform_all(e, &|n| match n {
        Expression::Table(mut t) => {
            name_ref(&mut t);
            Ok(Expression::Table(t))
        }
        Expression::Column(mut c) => {
            if let Some(t) = c.table.as_mut() {
                ident(t);
            }
            Ok(Expression::Column(c))
        }
        Expression::CreateTable(mut c) => {
            name_ref(&mut c.name);
            Ok(Expression::CreateTable(c))
        }
        Expression::CreateIndex(mut c) => {
            name_ref(&mut c.table);
            Ok(Expression::CreateIndex(c))
        }
        Expression::DropIndex(mut d) => {
            name_ref(&mut d.name);
            if let Some(t) = d.table.as_mut() {
                name_ref(t);
            }
            Ok(Expression::DropIndex(d))
        }
        Expression::DropTable(mut d) => {
            d.names.iter_mut().for_each(&name_ref);
            Ok(Expression::DropTable(d))
        }
        Expression::AlterTable(mut a) => {
            name_ref(&mut a.name);
            Ok(Expression::AlterTable(a))
        }
        // polyglot does not descend into `ANALYZE`.
        Expression::Analyze(mut a) => {
            match a.this.as_deref_mut() {
                Some(Expression::Table(t)) => name_ref(t),
                Some(Expression::StageReference(r)) => stage(&mut r.name),
                _ => {}
            }
            Ok(Expression::Analyze(a))
        }
        Expression::StageReference(mut r) => {
            stage(&mut r.name);
            Ok(Expression::StageReference(r))
        }
        Expression::Truncate(mut t) => {
            name_ref(&mut t.table);
            Ok(Expression::Truncate(t))
        }
        Expression::Insert(mut i) => {
            name_ref(&mut i.table);
            Ok(Expression::Insert(i))
        }
        Expression::Update(mut u) => {
            name_ref(&mut u.table);
            u.extra_tables.iter_mut().for_each(&name_ref);
            Ok(Expression::Update(u))
        }
        Expression::Delete(mut d) => {
            name_ref(&mut d.table);
            d.using.iter_mut().for_each(&name_ref);
            d.tables.iter_mut().for_each(&name_ref);
            Ok(Expression::Delete(d))
        }
        other => Ok(other),
    })
}

pub(crate) fn is_temp(name: &Identifier) -> bool {
    !name.quoted && name.name.starts_with('#')
}

fn strip(name: &mut Identifier) {
    if is_temp(name) {
        name.name = name.name.trim_start_matches('#').to_string();
    }
}

/// polyglot reads a name that starts with a parameter, such as `@schema.#t`, as one
/// Snowflake stage reference whose text is the whole name; the table is its last part.
fn strip_stage(name: &mut String) {
    if let Some(dot) = name.rfind('.') {
        if name[dot + 1..].starts_with('#') {
            let table = name[dot + 1..].trim_start_matches('#').to_string();
            name.truncate(dot + 1);
            name.push_str(&table);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::{duck, pg};

    #[test]
    fn temp_table_loses_hash() {
        assert_eq!(duck("SELECT * FROM #my_temp;"), "SELECT * FROM my_temp;");
        assert_eq!(duck("SELECT #t.a FROM #t"), "SELECT t.a FROM t");
        assert_eq!(pg("TRUNCATE TABLE #t"), "TRUNCATE TABLE t");
        assert_eq!(duck("CREATE INDEX i ON #t (a)"), "CREATE INDEX i ON t(a)");
        assert_eq!(pg("SELECT * FROM @schema.#t"), "SELECT * FROM @schema.t");
    }

    #[test]
    fn temp_rewrite_skips_string_literals() {
        assert_eq!(duck("SELECT '#x' FROM #t"), "SELECT '#x' FROM t");
    }

    #[test]
    fn drop_index_on_temp_table() {
        assert_eq!(
            duck("DROP INDEX IF EXISTS idx_1 ON #my_temp"),
            "DROP INDEX IF EXISTS idx_1"
        );
    }

    #[test]
    fn temp_targets_stay_temporary() {
        assert_eq!(
            duck("CREATE TABLE #t (a INT)"),
            "CREATE TEMPORARY TABLE t (a INT)"
        );
        assert_eq!(
            duck("SELECT a INTO #t FROM b"),
            "CREATE TEMPORARY TABLE t AS SELECT a FROM b;\nANALYZE t"
        );
        assert_eq!(
            pg("SELECT a INTO #t FROM b"),
            "CREATE TEMPORARY TABLE t AS SELECT a FROM b;\nANALYZE t"
        );
    }
}
