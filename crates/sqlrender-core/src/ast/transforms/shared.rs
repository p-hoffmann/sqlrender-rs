//! Generic helpers of the statement-level target passes (spark, bigquery, hive, impala,
//! netezza and iris): the write dialect, table names, `Command` nodes and table properties.
//! They carry no dialect's rules; those stay in the dialect modules.

use super::build::string_value;
use crate::ast::TransformCtx;
use polyglot_sql::expressions::{Command, CreateTable, TableRef};
use polyglot_sql::{Dialect, Expression};

/// The polyglot dialect that writes `ctx.target`'s SQL (its `ohdsi-*` writer).
pub(super) fn writer(ctx: &TransformCtx) -> polyglot_sql::Result<Dialect> {
    let name = crate::ast::polyglot_target(ctx.target, true);
    Dialect::get_by_name(name)
        .ok_or_else(|| polyglot_sql::Error::Internal(format!("dialect {name} is not registered")))
}

/// The table `t` as `d` writes it, without its alias.
pub(super) fn table_name(t: &TableRef, d: &Dialect) -> polyglot_sql::Result<String> {
    let mut t = t.clone();
    t.alias = None;
    d.generate(&Expression::Table(Box::new(t)))
}

/// A statement printed as the text `this`.
pub(super) fn command(this: String) -> polyglot_sql::Result<Expression> {
    Ok(Expression::Command(Box::new(Command { this })))
}

/// Removes the table property `name` (a marker a source pass put there), wherever polyglot
/// left it: in `with_properties`, or in a `TBLPROPERTIES` list (`properties`), where
/// polyglot's tsql → Spark/Hive pass moves it. Whether it was there.
pub(super) fn remove_property(ct: &mut CreateTable, name: &str) -> bool {
    let before = ct.with_properties.len();
    ct.with_properties.retain(|(k, _)| k != name);
    let mut found = ct.with_properties.len() != before;
    let is_name =
        |e: &Expression| matches!(e, Expression::Eq(op) if string_value(&op.left) == Some(name));
    for p in &mut ct.properties {
        if let Expression::Properties(list) = p {
            let n = list.expressions.len();
            list.expressions.retain(|e| !is_name(e));
            found |= list.expressions.len() != n;
        }
    }
    ct.properties
        .retain(|p| !matches!(p, Expression::Properties(list) if list.expressions.is_empty()));
    found
}

/// Removes the `WITH (...)` property `name` (case-insensitive) and returns its value; `None`
/// if it is not there. For targets whose writer keeps `with_properties` as written.
pub(super) fn take_with_property(ct: &mut CreateTable, name: &str) -> Option<String> {
    let i = ct
        .with_properties
        .iter()
        .position(|(k, _)| k.eq_ignore_ascii_case(name))?;
    Some(ct.with_properties.remove(i).1)
}

/// Whether the query has a `WITH` clause.
pub(super) fn has_with(q: &Expression) -> bool {
    match q {
        Expression::Select(s) => s.with.is_some(),
        Expression::Union(u) => u.with.is_some(),
        Expression::Intersect(i) => i.with.is_some(),
        Expression::Except(x) => x.with.is_some(),
        _ => false,
    }
}
