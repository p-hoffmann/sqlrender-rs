//! T-SQL temp tables (source side), by the target's [`TempStrategy`]. Only identifiers are
//! touched; string literals such as `'#x'` are not.
//!
//! **Native** (DuckDB, PostgreSQL): the target has real temp tables, so SqlRender just drops
//! the `#`: `#name` → `name`, with `CREATE TABLE #t` / `SELECT ... INTO #t` becoming
//! temporary.
//!
//! **Emulated** (Oracle, Spark): temp tables are ordinary tables with a per-session name, SqlRender's
//! `#` → `%temp_prefix%%session_id%` (`replacementPatterns.csv`, with `%temp_prefix%` the temp
//! emulation schema and a `.`, or nothing; `SqlTranslate.translateSqlWithPath`):
//! - a table `#t` → `<schema>.<session id>t` (`<session id>t` without a schema);
//! - a column qualifier `#t.a` → `<session id>t.a` (SqlRender's `#@table.@field` row: the
//!   qualifier names the table, not its schema);
//! - `CREATE TABLE #t` (also from `SELECT … INTO #t`) is an ordinary `CREATE TABLE`, marked
//!   [`EMULATED_TEMP`] so the target's statement pass drops a leftover table first, as the
//!   profile's [`TempDrop`] says (Spark: [`drop_if_exists`]; Oracle: a PL/SQL block);
//! - a global temp name (`##t`), as the profile's [`TempGlobal`] says. Spark: emulated like a
//!   local one with each `#` becoming the session id, `<schema>.<session id><session id>t`
//!   (SqlRender's `#` row applies to both `#`s; with a temp emulation schema SqlRender writes
//!   `<schema>.<session id><schema>.<session id>t`, a three-part name Spark reads as
//!   `catalog.schema.table`, so the schema is written once). Oracle: as written everywhere
//!   (table, column qualifier, `CREATE TABLE`), as SqlRender protects `##` (`replacementPatterns.csv` oracle rows `##` →
//!   `<hash><hash>` before its `#` rules and back after them). polyglot's T-SQL → Oracle pass
//!   would strip the `#`s of a table name, so `##` is hidden behind [`GLOBAL_MARK`] here and
//!   restored by [`restore_global`] on the target side, in the tree; a target pass that
//!   prints part of the tree as text first (e.g. Oracle's aliased `@schema.##t x`) is caught
//!   by [`unhide_global`], which restores every marker left in the generated SQL.
//!
//! Names are never shortened: an emulated name is exactly SqlRender's, `<session id><name>`
//! whatever its length (SqlRender's `check` only warns about names over 63 characters), so a
//! table made through SqlRender (e.g. DatabaseConnector's `insertTable(tempTable = TRUE)`) and
//! one made here in the same session are the same table. Oracle 12.2 and later allow 128-byte
//! names; on older versions a name over 30 bytes fails there, as SqlRender's does.

use crate::ast::engines::target_side;
use crate::ast::profile::{TempDrop, TempGlobal, TempPrefix, TempStrategy};
use crate::ast::TransformCtx;
use polyglot_sql::expressions::{Identifier, TableRef};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::Expression;

/// Table property marking the `CREATE TABLE` of an emulated temp table: the target's
/// statement pass drops any table of that name first.
pub(crate) const EMULATED_TEMP: &str = "ohdsi:emulated-temp";

/// Stands in for a global temp name's `##` between [`rewrite`] and [`restore_global`] on
/// emulating targets, so polyglot's T-SQL temp-table rewrite leaves the name alone.
pub(crate) const GLOBAL_MARK: &str = "ohdsi_global_temp__";

/// The emulated table name for temp table `name` (without its `#`): SqlRender's `#` →
/// `%session_id%` (`replacementPatterns.csv`), unshortened.
pub(crate) fn emulated_name(session: &str, name: &str) -> String {
    format!("{session}{name}")
}

pub(crate) fn rewrite(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    if let Some((drop, global, prefix)) = emulated_strategy(ctx) {
        return emulate(e, ctx, drop, global == TempGlobal::Emulated, prefix);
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

/// The target's [`TempDrop`], [`TempGlobal`] and [`TempPrefix`] if it emulates temp tables.
fn emulated_strategy(ctx: &TransformCtx) -> Option<(TempDrop, TempGlobal, TempPrefix)> {
    match target_side(ctx.target).temp {
        TempStrategy::Emulated {
            drop,
            global,
            prefix,
        } => Some((drop, global, prefix)),
        TempStrategy::Native => None,
    }
}

/// The target's [`TempDrop`] if it emulates temp tables.
fn emulated(ctx: &TransformCtx) -> Option<TempDrop> {
    emulated_strategy(ctx).map(|(drop, _, _)| drop)
}

/// `DROP TABLE IF EXISTS <name>` for a `CREATE TABLE` marked [`EMULATED_TEMP`] on a target
/// whose drop is [`TempDrop::IfExists`] (see the module docs); `None` on other targets.
pub(crate) fn drop_if_exists(name: &str, ctx: &TransformCtx) -> Option<String> {
    (emulated(ctx)? == TempDrop::IfExists).then(|| format!("DROP TABLE IF EXISTS {name}"))
}

/// [`TempStrategy::Emulated`] (see the module docs).
/// `globals` is whether a global temp name is emulated too ([`TempGlobal::Emulated`]).
fn emulate(
    e: Expression,
    ctx: &TransformCtx,
    drop: TempDrop,
    globals: bool,
    prefix: TempPrefix,
) -> polyglot_sql::Result<Expression> {
    // An emulated name: a local temp name, or any temp name when globals are emulated too.
    let emulated = |i: &Identifier| is_local_temp(i) || (globals && is_temp(i));
    // Mark temp targets first, while the `#` is still there.
    let e = transform_all(e, &|n| match n {
        Expression::CreateTable(mut c) if emulated(&c.name.name) => {
            c.temporary = false;
            if drop != TempDrop::Keep {
                c.with_properties
                    .push((EMULATED_TEMP.to_string(), String::new()));
            }
            Ok(Expression::CreateTable(c))
        }
        other => Ok(other),
    })?;
    let session = ctx.session_id.as_str();
    let schema = ctx.temp_prefix.strip_suffix('.').filter(|s| !s.is_empty());
    // What each `#` of a name becomes where the temp emulation schema is written before every
    // `#` ([`TempPrefix::EveryHash`]): `<schema>.<session id>`.
    let every_hash = prefix == TempPrefix::EveryHash;
    let full = match schema {
        Some(s) if every_hash => format!("{s}.{session}"),
        _ => session.to_string(),
    };
    let ident = |i: &mut Identifier| {
        if emulated(i) {
            i.name = hashes_to(&full, &full, &i.name);
        } else if is_temp(i) {
            i.name = format!("{GLOBAL_MARK}{}", &i.name[2..]);
        }
    };
    let table = |t: &mut TableRef| {
        if !emulated(&t.name) {
            ident(&mut t.name);
        } else if t.schema.is_none() {
            // The schema once, on the reference; any further `#` as `ident` writes it.
            t.schema = schema.map(Identifier::new);
            t.name.name = hashes_to(session, &full, &t.name.name);
        } else {
            // A temp name under a schema of its own (`s.#t`): only SqlRender's text rule
            // ([`TempPrefix::EveryHash`]) writes the temp emulation schema after it.
            t.name.name = hashes_to(&full, &full, &t.name.name);
        }
    };
    let stage = |s: &mut String| {
        if let Some(dot) = s.rfind('.') {
            let name = &s[dot + 1..];
            let renamed = if globals && name.starts_with('#') {
                hashes_to(&full, &full, name)
            } else if let Some(global) = name.strip_prefix("##") {
                format!("{GLOBAL_MARK}{global}")
            } else if let Some(local) = name.strip_prefix('#') {
                emulated_name(&full, local)
            } else {
                return;
            };
            s.truncate(dot + 1);
            s.push_str(&renamed);
        }
    };
    rename_tables(e, &table, &ident, &stage)
}

/// Target side, on emulating targets: [`GLOBAL_MARK`]`t` → `##t` (see the module docs).
pub(crate) fn restore_global(
    e: Expression,
    _ctx: &TransformCtx,
) -> polyglot_sql::Result<Expression> {
    let ident = |i: &mut Identifier| {
        if let Some(rest) = i.name.strip_prefix(GLOBAL_MARK) {
            i.name = format!("##{rest}");
        }
    };
    let stage = |s: &mut String| {
        if let Some(at) = s.find(GLOBAL_MARK) {
            s.replace_range(at..at + GLOBAL_MARK.len(), "##");
        }
    };
    rename(e, &ident, &stage)
}

/// Backstop for [`restore_global`] on emulating targets: every [`GLOBAL_MARK`] still in the
/// generated SQL (e.g. inside a `Raw` node a target pass printed before the restore) → `##`,
/// so the marker cannot reach the output on any path. The marker is only ever made from a
/// `##` name by [`rewrite`], so the text replacement restores exactly what it hid.
pub(crate) fn unhide_global(sql: String, ctx: &TransformCtx) -> String {
    if emulated(ctx).is_some() && sql.contains(GLOBAL_MARK) {
        sql.replace(GLOBAL_MARK, "##")
    } else {
        sql
    }
}

/// `#t` → `<first>t`, `##t` → `<first><rest>t`: each leading `#` becomes the session id
/// (with [`TempPrefix::EveryHash`], `rest` and a qualifier's `first` also carry the temp
/// emulation schema), as SqlRender's `#` row does.
fn hashes_to(first: &str, rest: &str, name: &str) -> String {
    let tail = name.trim_start_matches('#');
    let hashes = name.len() - tail.len();
    let mut out = String::new();
    for i in 0..hashes {
        out.push_str(if i == 0 { first } else { rest });
    }
    out.push_str(tail);
    out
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
