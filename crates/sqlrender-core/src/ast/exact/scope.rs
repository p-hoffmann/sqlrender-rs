use super::Result;
use crate::ast::pipeline::Plan;
use crate::engine::rules::Pair;
use crate::engine::semantics::Fold;
use crate::engine::types::{NType, Operand};
use crate::engine::{Catalog, OutputNames, View};
use crate::error::TranslateError;
use polyglot_sql::expressions::{
    From, GroupBy, Having, Join, Limit, Offset, OrderBy, Select, Where, With,
};
use polyglot_sql::Expression;
use std::cell::Cell;
use std::collections::HashSet;

pub(super) struct Translator<'a> {
    /// The pair's rules: what both engines give alike.
    pub(super) pair: &'a Pair,
    /// The engines' profiles (their dialects).
    pub(super) plan: &'a Plan,
    /// The name the target's catalog is attached under in the source (empty: none).
    pub(super) catalog_alias: &'a str,
    pub(super) default_schema: Option<&'a str>,
    /// The target's catalog.
    pub(super) catalog: &'a dyn Catalog,
    /// How the source sees the catalog's columns.
    pub(super) view: &'static View,
    /// The source types of the parameters `$1` … the caller gave.
    pub(super) params: &'a [NType],
    /// How the statement's output columns are named.
    pub(super) output: OutputNames,
    /// Per parameter: whether the statement uses it.
    pub(super) used: Vec<Cell<bool>>,
    /// Whether the statement translates an `upper` whose override admits it only with ASCII
    /// text parameters (see "Case mapping").
    pub(super) upper: Cell<bool>,
}

impl Translator<'_> {
    /// `Unsupported`: `construct` of the source engine (its name before it).
    pub(super) fn decline<T>(&self, construct: impl std::fmt::Display) -> Result<T> {
        self.declined(format!("{} {construct}", self.pair.from.display))
    }

    /// `Unsupported` with a whole `message` (one of the pair's rules').
    pub(super) fn declined<T>(&self, message: impl Into<String>) -> Result<T> {
        Err(TranslateError::Unsupported {
            construct: message.into(),
            target: self.plan.to.engine.name().to_string(),
        })
    }

    /// The source engine's name, for messages.
    pub(super) fn source_display(&self) -> &'static str {
        self.pair.from.display
    }

    /// The target engine's name, for messages.
    pub(super) fn to_name(&self) -> &'static str {
        self.pair.to.display
    }

    /// How the source matches names: its identifiers' case rule, in ASCII.
    pub(super) fn key(&self, name: &str) -> String {
        match self.pair.from.identifiers.unquoted {
            Fold::Upper => name.to_ascii_uppercase(),
            Fold::Lower | Fold::Insensitive => name.to_ascii_lowercase(),
        }
    }

    /// Whether `op` is an integer the target holds fewer values of than the source sees in it
    /// (a HANA `TINYINT`, a DuckDB `SMALLINT`): compared, ordered, grouped, returned, divided
    /// and cast, never computed with in its own type.
    pub(super) fn holds_fewer(&self, op: &Operand) -> bool {
        matches!(op, Operand::Typed(t) if matches!(t.src, NType::Int { .. }))
            && !self.pair.computes(op)
    }
}

/// A column as written for the target, with its operand.
#[derive(Clone)]
pub(super) struct Col {
    pub(super) name: String,
    pub(super) op: Operand,
    /// Written `CAST(… AS <float>)`: a target column the view converts (its `cast_dst`).
    pub(super) as_double: bool,
}

/// A `WITH` query: its name and columns, as written for the target (lower case).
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

/// A table of a `FROM` clause: the name the source matches it by ([`Translator::key`]), the
/// qualifier written for the target, and its columns as written for the target.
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
    /// `GROUP BY`, `HAVING` and `ORDER BY`, where the source may read a select-list alias (see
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
    /// The select list's aliases ([`Translator::key`]) that are not a column's alias of its own
    /// name.
    pub(super) aliases: &'s HashSet<String>,
    /// The select list's output names ([`Translator::key`]: an alias, or a bare column's name),
    /// each with its source expression.
    pub(super) items: &'s [(String, Expression)],
    /// The `GROUP BY` expressions, as written for the target: no two rows of the `SELECT` share
    /// their values (see [`Scope::total`]).
    pub(super) keys: Option<&'s [Expression]>,
    /// Whether the select list has a `*` or `t.*`.
    pub(super) has_star: bool,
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

impl Translator<'_> {
    /// The parts of `s` the translation reads; anything else is declined.
    pub(super) fn parts(&self, mut s: Select) -> Result<Parts> {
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
            return self.decline(
                "SELECT clause other than FROM, JOIN, WHERE, GROUP BY, HAVING, ORDER BY, LIMIT \
                 and OFFSET",
            );
        }
        Ok(parts)
    }
}

/// A column found by name: as written for the target, its operand, and the qualifier written.
pub(super) type Found = (Expression, Operand, String);
