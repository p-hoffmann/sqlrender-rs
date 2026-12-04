//! T-SQL temp tables (source side), by the target's [`TempStrategy`]. Only identifiers are
//! touched; string literals such as `'#x'` are not.
//!
//! **Native** (DuckDB, PostgreSQL): the target has real temp tables, so SqlRender just drops
//! the `#`: `#name` → `name`, with `CREATE TABLE #t` / `SELECT ... INTO #t` becoming
//! temporary.
//!
//! **Emulated** (Oracle): temp tables are ordinary tables with a per-session name, SqlRender's
//! `#` → `%temp_prefix%%session_id%` (`replacementPatterns.csv`, with `%temp_prefix%` the temp
//! emulation schema and a `.`, or nothing; `SqlTranslate.translateSqlWithPath`):
//! - a table `#t` → `<schema>.<session id>t` (`<session id>t` without a schema);
//! - a column qualifier `#t.a` → `<session id>t.a` (SqlRender's `#@table.@field` row: the
//!   qualifier names the table, not its schema);
//! - `CREATE TABLE #t` (also from `SELECT … INTO #t`) is an ordinary `CREATE TABLE`, marked
//!   [`EMULATED_TEMP`] so the target's statement pass drops a leftover table first;
//! - a global temp name (`##t`) stays as written, as SqlRender protects `##`.
//!
//! Oracle before 12.2 allows 30 bytes per name. SqlRender has no rule for that (its `check`
//! only warns about names over 63 characters); an emulated name over 30 bytes is shortened by
//! [`emulated_name`] to a deterministic 30-byte name, so every statement of a script (and
//! every script of a session) refers to the same table.

use crate::ast::profile::{profile, TempStrategy};
use crate::ast::TransformCtx;
use polyglot_sql::expressions::{Identifier, TableRef};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::Expression;

/// Table property marking the `CREATE TABLE` of an emulated temp table: the target's
/// statement pass drops any table of that name first.
pub(crate) const EMULATED_TEMP: &str = "ohdsi:emulated-temp";

/// The longest emulated name (bytes): Oracle's limit before 12.2.
const MAX_EMULATED_NAME: usize = 30;

/// The emulated table name for temp table `name` (without its `#`): `<session id><name>`, as
/// SqlRender writes it, when that fits in [`MAX_EMULATED_NAME`] bytes. A longer one keeps as
/// much of `name` as fits before `_` and 8 hex digits of a 32-bit FNV-1a hash of the whole
/// name (lower-cased: unquoted names are case-insensitive), so it stays the same in every
/// statement and two long names that share a start still differ.
pub(crate) fn emulated_name(session: &str, name: &str) -> String {
    let full = format!("{session}{name}");
    if full.len() <= MAX_EMULATED_NAME {
        return full;
    }
    let hash = name.to_lowercase().bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    let suffix = format!("_{hash:08x}");
    let room = MAX_EMULATED_NAME.saturating_sub(session.len() + suffix.len());
    let mut kept = String::new();
    for c in name.chars() {
        if kept.len() + c.len_utf8() > room {
            break;
        }
        kept.push(c);
    }
    format!("{session}{kept}{suffix}")
}

pub(crate) fn rewrite(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    if profile(ctx.target).is_some_and(|p| p.temp == TempStrategy::Emulated) {
        return emulate(e, ctx);
    }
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

/// [`TempStrategy::Emulated`] (see the module docs).
fn emulate(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    // Mark temp targets first, while the `#` is still there.
    let e = transform_all(e, &|n| match n {
        Expression::CreateTable(mut c) if is_local_temp(&c.name.name) => {
            c.temporary = false;
            c.with_properties
                .push((EMULATED_TEMP.to_string(), String::new()));
            Ok(Expression::CreateTable(c))
        }
        other => Ok(other),
    })?;
    let session = ctx.session_id.as_str();
    let schema = ctx.temp_prefix.strip_suffix('.').filter(|s| !s.is_empty());
    let ident = |i: &mut Identifier| {
        if is_local_temp(i) {
            i.name = emulated_name(session, &i.name[1..]);
        }
    };
    let table = |t: &mut TableRef| {
        if is_local_temp(&t.name) {
            ident(&mut t.name);
            if t.schema.is_none() {
                t.schema = schema.map(Identifier::new);
            }
        }
    };
    let stage = |s: &mut String| {
        if let Some(dot) = s.rfind('.') {
            let name = &s[dot + 1..];
            if name.starts_with('#') && !name.starts_with("##") {
                let emulated = emulated_name(session, &name[1..]);
                s.truncate(dot + 1);
                s.push_str(&emulated);
            }
        }
    };
    rename_tables(e, &table, &ident, &stage)
}

/// A local temp name (`#t`, not a global `##t`).
fn is_local_temp(name: &Identifier) -> bool {
    is_temp(name) && !name.name.starts_with("##")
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
