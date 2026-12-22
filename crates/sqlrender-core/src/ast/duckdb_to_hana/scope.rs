use super::catalog::HanaCatalog;
use super::params::DuckDbParamType;
use super::types::Class;
use super::{unsupported, Result};
use polyglot_sql::expressions::{
    From, GroupBy, Having, Join, Limit, Offset, OrderBy, Select, Where, With,
};
use polyglot_sql::Expression;
use std::cell::Cell;
use std::collections::HashSet;

pub(super) struct Translator<'a> {
    pub(super) catalog_alias: &'a str,
    pub(super) default_schema: Option<&'a str>,
    pub(super) catalog: &'a dyn HanaCatalog,
    /// The DuckDB types of the parameters `$1` … the caller gave.
    pub(super) params: &'a [DuckDbParamType],
    /// Per parameter: whether the statement uses it.
    pub(super) used: Vec<Cell<bool>>,
    /// Whether the statement translates an `upper`: every text parameter's value must then be
    /// ASCII (see "Case mapping").
    pub(super) upper: Cell<bool>,
}

/// A column as written for HANA, with its class.
#[derive(Clone)]
pub(super) struct Col {
    pub(super) name: String,
    pub(super) class: Class,
    /// Written `CAST(… AS DOUBLE)` (see [`class_of`](super::types::class_of)).
    pub(super) as_double: bool,
}

/// A `WITH` query: its name and columns, as written for HANA (lower case).
pub(super) struct CteDef {
    pub(super) name: String,
    pub(super) columns: Vec<Col>,
    /// Its `ORDER BY`, not written (see "Inner order").
    pub(super) order: Vec<Pending>,
}

/// An item of the `ORDER BY` of a `WITH` query or derived table: the output column (by
/// position) it orders by, None if it is not one. Written where the query reading it keeps its
/// rows in order (see "Inner order").
#[derive(Clone, Copy)]
pub(super) struct Pending {
    pub(super) column: Option<usize>,
    pub(super) desc: bool,
    pub(super) nulls_first: bool,
}

/// A table of a `FROM` clause: the name DuckDB matches it by ([`key`](super::key)), the qualifier written
/// for HANA, and its columns as written for HANA.
pub(super) struct Source {
    pub(super) key: String,
    pub(super) qualifier: String,
    pub(super) columns: Vec<Col>,
    /// The order of a `WITH` query or derived table, not written (see "Inner order").
    pub(super) order: Vec<Pending>,
}

/// Where a column reference is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Clause {
    Other,
    /// `GROUP BY`, `HAVING` and `ORDER BY`, where DuckDB may read a select-list alias (see
    /// "Select-list aliases").
    GroupBy,
    Having,
    OrderBy,
}

/// What a `SELECT` is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    /// The statement: output columns `c1` …, `ORDER BY` and `LIMIT` allowed.
    Top,
    /// A `WITH` query: its columns are named.
    Cte,
    /// The query of `IN (…)`: one column.
    In,
    /// The query of `EXISTS (…)`: its select list is not read (written `SELECT 1`).
    Exists,
}

/// The names one `SELECT` sees: its tables, its select-list aliases, and the queries around it.
pub(super) struct Scope<'s, 't> {
    pub(super) tr: &'s Translator<'t>,
    pub(super) ctes: &'s [CteDef],
    pub(super) sources: &'s [Source],
    /// The select list's aliases ([`key`](super::key)) that are not a column's alias of its own name.
    pub(super) aliases: &'s HashSet<String>,
    /// The select list's output names ([`key`](super::key): an alias, or a bare column's name), each with
    /// its DuckDB expression.
    pub(super) items: &'s [(String, Expression)],
    /// The `GROUP BY` expressions, as written for HANA: no two rows of the `SELECT` share
    /// their values (see [`Scope::total`]).
    pub(super) keys: Option<&'s [Expression]>,
    pub(super) outer: Option<&'s Scope<'s, 't>>,
}

/// The parts of a `SELECT` the translation reads; everything else must be absent.
pub(super) struct Parts {
    pub(super) expressions: Vec<Expression>,
    pub(super) from: Option<From>,
    pub(super) joins: Vec<Join>,
    pub(super) where_clause: Option<Where>,
    pub(super) group_by: Option<GroupBy>,
    pub(super) having: Option<Having>,
    pub(super) order_by: Option<OrderBy>,
    pub(super) limit: Option<Limit>,
    pub(super) offset: Option<Offset>,
    pub(super) distinct: bool,
    pub(super) with: Option<With>,
}

pub(super) fn parts(mut s: Select) -> Result<Parts> {
    let parts = Parts {
        expressions: std::mem::take(&mut s.expressions),
        from: s.from.take(),
        joins: std::mem::take(&mut s.joins),
        where_clause: s.where_clause.take(),
        group_by: s.group_by.take(),
        having: s.having.take(),
        order_by: s.order_by.take(),
        limit: s.limit.take(),
        offset: s.offset.take(),
        distinct: std::mem::take(&mut s.distinct),
        with: s.with.take(),
    };
    s.leading_comments.clear();
    s.post_select_comments.clear();
    s.source_dialect = None;
    if s != Select::new() {
        return unsupported(
            "DuckDB SELECT clause other than FROM, JOIN, WHERE, GROUP BY, HAVING, ORDER BY, \
             LIMIT and OFFSET",
        );
    }
    Ok(parts)
}

/// A column found by name: as written for HANA, its class, and the qualifier written.
pub(super) type Found = (Expression, Class, String);
