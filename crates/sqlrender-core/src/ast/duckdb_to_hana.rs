//! DuckDB SQL pushed down to SAP HANA (see [`crate::translate_duckdb_to_hana()`]).
//!
//! The statement is parsed by polyglot's DuckDB reader and rebuilt node by node for polyglot's
//! HANA writer, which only generates (no transform runs). Only what is on the allow-list below
//! is rebuilt; anything else is [`TranslateError::Unsupported`], never passed through, because
//! the result on HANA must be DuckDB's:
//!
//! - one `SELECT`, with a `WITH` (not recursive) at the top: `FROM` with catalog tables and
//!   `WITH` names, comma, `CROSS`, `INNER` and `LEFT` joins, `WHERE`, `GROUP BY` and `ORDER BY`
//!   (`WITH` queries: `FROM` and `WHERE` only);
//! - column references, `*` and `t.*`, string and decimal number literals, `NULL`, the
//!   comparisons `=`, `<>`, `<`, `<=`, `>`, `>=`, `AND`, `OR`, `NOT`, `IS [NOT] NULL` and
//!   parentheses.
//!
//! ## Names
//!
//! DuckDB matches every name ignoring case, quoted or not; HANA matches a quoted name exactly.
//! Each table is resolved through the [`HanaCatalog`] to HANA's spelling of its schema, name
//! and columns, and every column reference is written qualified and quoted
//! (`"PERSON"."PERSON_ID"`), so HANA never resolves a name on its own. A name that matches no
//! column, or more than one, is unsupported. Table aliases, `WITH` names and the columns of a
//! `WITH` query are written in lower case, quoted.
//!
//! A table is `<catalog alias>.<schema>.<table>`, or, with a default schema, `<schema>.<table>`
//! or `<table>` (a one-part name is a `WITH` name first, as in DuckDB). Any other catalog
//! (DuckDB's own tables, `temp`, another attached database) is unsupported.
//!
//! ## Output columns
//!
//! The top-level select list is aliased `"c1"` … `"cN"`, `*` and `t.*` expanded from the
//! catalog in table order, so the caller reads the result by position.
//!
//! ## Order
//!
//! DuckDB sorts `NULL` last in both directions unless told otherwise; HANA sorts it first
//! ascending. Every `ORDER BY` item says `NULLS FIRST` or `NULLS LAST`. An unqualified name in
//! `ORDER BY` that is also a select-list alias is unsupported: DuckDB orders by the alias.

use super::is_parse_error;
use crate::error::TranslateError;
use polyglot_sql::expressions::{
    Alias, BinaryOp, Column, From, GroupBy, Identifier, IsNull, Join, JoinKind, Literal, Null,
    OrderBy, Ordered, Paren, Select, Star, TableRef, UnaryOp, Where, With,
};
use polyglot_sql::{Dialect, DialectType, Expression};
use std::collections::HashSet;

/// The HANA side of the names in a DuckDB statement: how HANA spells a schema, a table and
/// its columns. DuckDB matches names ignoring case; HANA does not.
pub trait HanaCatalog {
    /// Exact HANA spelling of a schema, or None if absent / ambiguous by case.
    fn schema(&self, name: &str) -> Option<String>;
    /// Exact HANA spelling of a table and its columns in declared order.
    fn table(&self, schema: &str, name: &str) -> Option<HanaTable>;
}

/// A HANA table as [`HanaCatalog::table`] gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HanaTable {
    /// The table's name as HANA spells it.
    pub name: String,
    /// Its columns as HANA spells them, in declared order.
    pub columns: Vec<String>,
}

/// A statement for HANA and the number of columns it returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushdownSql {
    /// The HANA statement.
    pub sql: String,
    /// The number of columns of its result.
    pub columns: usize,
}

const TARGET: &str = "hana";

type Result<T> = std::result::Result<T, TranslateError>;

fn unsupported<T>(construct: impl Into<String>) -> Result<T> {
    Err(TranslateError::Unsupported {
        construct: construct.into(),
        target: TARGET.to_string(),
    })
}

/// How DuckDB compares names.
fn key(name: &str) -> String {
    name.to_lowercase()
}

pub(crate) fn translate(
    sql: &str,
    catalog_alias: &str,
    default_schema: Option<&str>,
    catalog: &dyn HanaCatalog,
) -> Result<PushdownSql> {
    let statements = super::parse(sql, "duckdb").map_err(|e| {
        if is_parse_error(&e) {
            TranslateError::Parse {
                statement: 1,
                message: e.to_string(),
            }
        } else {
            super::engine_error(&e)
        }
    })?;
    let statement = match <[Expression; 1]>::try_from(statements) {
        Ok([statement]) => statement,
        Err(_) => return unsupported("DuckDB input of other than one statement"),
    };
    let Expression::Select(select) = statement else {
        return unsupported(format!(
            "DuckDB {} statement (only SELECT)",
            statement.variant_name()
        ));
    };
    let translator = Translator {
        catalog_alias,
        default_schema,
        catalog,
    };
    let (select, names) = translator.query(*select)?;
    let sql = Dialect::get(DialectType::HANA)
        .generate(&Expression::Select(Box::new(select)))
        .map_err(|e| super::engine_error(&e))?;
    Ok(PushdownSql {
        sql,
        columns: names.len(),
    })
}

struct Translator<'a> {
    catalog_alias: &'a str,
    default_schema: Option<&'a str>,
    catalog: &'a dyn HanaCatalog,
}

/// A `WITH` query: its name and columns, as written for HANA (lower case).
struct CteDef {
    name: String,
    columns: Vec<String>,
}

/// A table of a `FROM` clause: the name DuckDB matches it by ([`key`]), the qualifier written
/// for HANA, and its columns as written for HANA.
struct Source {
    key: String,
    qualifier: String,
    columns: Vec<String>,
}

/// Where a column reference is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Clause {
    Other,
    /// `ORDER BY`, where DuckDB reads a select-list alias first.
    OrderBy,
}

struct Scope<'s> {
    sources: &'s [Source],
    /// The select list's explicit aliases ([`key`]).
    aliases: &'s HashSet<String>,
}

/// The parts of a `SELECT` the translation reads; everything else must be absent.
struct Parts {
    expressions: Vec<Expression>,
    from: Option<From>,
    joins: Vec<Join>,
    where_clause: Option<Where>,
    group_by: Option<GroupBy>,
    order_by: Option<OrderBy>,
    with: Option<With>,
}

fn parts(mut s: Select) -> Result<Parts> {
    let parts = Parts {
        expressions: std::mem::take(&mut s.expressions),
        from: s.from.take(),
        joins: std::mem::take(&mut s.joins),
        where_clause: s.where_clause.take(),
        group_by: s.group_by.take(),
        order_by: s.order_by.take(),
        with: s.with.take(),
    };
    s.leading_comments.clear();
    s.post_select_comments.clear();
    s.source_dialect = None;
    if s != Select::new() {
        return unsupported(
            "DuckDB SELECT clause other than FROM, JOIN, WHERE, GROUP BY and ORDER BY",
        );
    }
    Ok(parts)
}

fn quoted(name: &str) -> Identifier {
    Identifier::quoted(name)
}

fn column(qualifier: &str, name: &str) -> Expression {
    Expression::Column(Box::new(Column {
        name: quoted(name),
        table: Some(quoted(qualifier)),
        join_mark: false,
        trailing_comments: Vec::new(),
        span: None,
        inferred_type: None,
    }))
}

/// `e`, leaving `NULL` in its place.
fn take(e: &mut Expression) -> Expression {
    std::mem::replace(e, Expression::Null(Null))
}

impl Translator<'_> {
    /// The top-level query, and its output column names (`c1` …).
    fn query(&self, s: Select) -> Result<(Select, Vec<String>)> {
        let mut parts = parts(s)?;
        let mut ctes = Vec::new();
        let with = match parts.with.take() {
            None => None,
            Some(with) => Some(self.with(with, &mut ctes)?),
        };
        let (mut out, names) = self.select(parts, &ctes, true)?;
        out.with = with;
        Ok((out, names))
    }

    fn with(&self, mut with: With, defs: &mut Vec<CteDef>) -> Result<With> {
        if with.recursive || with.search.is_some() {
            return unsupported("DuckDB recursive WITH");
        }
        let mut ctes = Vec::with_capacity(with.ctes.len());
        for mut cte in std::mem::take(&mut with.ctes) {
            if !cte.columns.is_empty()
                || cte.materialized.is_some()
                || !cte.key_expressions.is_empty()
                || !cte.alias_first
            {
                return unsupported("DuckDB WITH query with a column list or options");
            }
            let name = key(&cte.alias.name);
            if defs.iter().any(|d| d.name == name) {
                return unsupported("DuckDB WITH name used twice");
            }
            let Expression::Select(body) = take(&mut cte.this) else {
                return unsupported("DuckDB WITH query other than SELECT");
            };
            let body = parts(*body)?;
            if body.with.is_some() {
                return unsupported("DuckDB nested WITH");
            }
            let (body, columns) = self.select(body, defs, false)?;
            cte.alias = quoted(&name);
            cte.this = Expression::Select(Box::new(body));
            cte.comments.clear();
            ctes.push(cte);
            defs.push(CteDef { name, columns });
        }
        with.ctes = ctes;
        with.leading_comments.clear();
        Ok(with)
    }

    /// One `SELECT` and its output column names: `c1` … at the top, else the names DuckDB
    /// gives its columns, in lower case.
    fn select(&self, p: Parts, ctes: &[CteDef], top: bool) -> Result<(Select, Vec<String>)> {
        if !top && (p.group_by.is_some() || p.order_by.is_some() || !p.joins.is_empty()) {
            return unsupported("DuckDB WITH query with JOIN, GROUP BY or ORDER BY");
        }
        let Some(from) = p.from else {
            return unsupported("DuckDB SELECT without FROM");
        };
        let mut out = Select::new();
        let mut sources = Vec::new();
        let mut from_out = Vec::with_capacity(from.expressions.len());
        for e in from.expressions {
            from_out.push(self.table(e, ctes, &mut sources)?);
        }
        out.from = Some(From {
            expressions: from_out,
        });
        let mut joins = Vec::with_capacity(p.joins.len());
        for join in p.joins {
            joins.push(self.join(join, ctes, &mut sources)?);
        }

        let aliases: HashSet<String> = p
            .expressions
            .iter()
            .filter_map(|e| match e {
                Expression::Alias(a) => Some(key(&a.alias.name)),
                _ => None,
            })
            .collect();
        let scope = Scope {
            sources: &sources,
            aliases: &aliases,
        };

        out.joins = joins
            .into_iter()
            .map(|(mut join, on)| {
                join.on = on.map(|e| scope.expr(e, Clause::Other)).transpose()?;
                Ok(join)
            })
            .collect::<Result<_>>()?;

        let mut items = Vec::new();
        for item in p.expressions {
            scope.item(item, &mut items)?;
        }
        let mut names: Vec<String> = Vec::with_capacity(items.len());
        for (i, (e, name)) in items.into_iter().enumerate() {
            let name = if top {
                format!("c{}", i + 1)
            } else {
                match name {
                    Some(n) if !names.contains(&n) => n,
                    Some(_) => {
                        return unsupported("DuckDB WITH query with a column name used twice")
                    }
                    None => return unsupported("DuckDB WITH query with an unnamed column"),
                }
            };
            out.expressions
                .push(Expression::Alias(Box::new(Alias::new(e, quoted(&name)))));
            names.push(name);
        }

        if let Some(w) = p.where_clause {
            out.where_clause = Some(Where {
                this: scope.expr(w.this, Clause::Other)?,
            });
        }
        if let Some(g) = p.group_by {
            if g.all.is_some() || g.totals {
                return unsupported("DuckDB GROUP BY ALL");
            }
            let mut exprs = Vec::with_capacity(g.expressions.len());
            for e in g.expressions {
                if matches!(e, Expression::Literal(_)) {
                    return unsupported("DuckDB GROUP BY position");
                }
                exprs.push(scope.expr(e, Clause::Other)?);
            }
            out.group_by = Some(GroupBy {
                expressions: exprs,
                all: None,
                totals: false,
                comments: Vec::new(),
            });
        }
        if let Some(o) = p.order_by {
            if o.siblings {
                return unsupported("DuckDB ORDER SIBLINGS BY");
            }
            let mut exprs = Vec::with_capacity(o.expressions.len());
            for ord in o.expressions {
                if ord.with_fill.is_some() || ord.nulls_auto {
                    return unsupported("DuckDB ORDER BY option");
                }
                if matches!(ord.this, Expression::Literal(_)) {
                    return unsupported("DuckDB ORDER BY position");
                }
                let this = scope.expr(ord.this, Clause::OrderBy)?;
                let mut item = if ord.desc {
                    Ordered::desc(this)
                } else {
                    Ordered::asc(this)
                };
                // DuckDB's default: NULLs last in both directions.
                item.nulls_first = Some(ord.nulls_first.unwrap_or(false));
                exprs.push(item);
            }
            out.order_by = Some(OrderBy {
                expressions: exprs,
                siblings: false,
                comments: Vec::new(),
            });
        }
        Ok((out, names))
    }

    /// A join written for HANA (without its condition), and its condition as DuckDB wrote it.
    fn join(
        &self,
        mut join: Join,
        ctes: &[CteDef],
        sources: &mut Vec<Source>,
    ) -> Result<(Join, Option<Expression>)> {
        let on = join.on.take();
        let plain = join.using.is_empty()
            && join.match_condition.is_none()
            && join.pivots.is_empty()
            && !join.deferred_condition
            && join.join_hint.is_none()
            && join.nesting_group == 0
            && !join.directed
            && join.nearest.is_none();
        let kind_ok = match join.kind {
            JoinKind::Implicit | JoinKind::Cross => on.is_none(),
            JoinKind::Inner | JoinKind::Left => on.is_some(),
            _ => false,
        };
        if !plain || !kind_ok {
            return unsupported(format!("DuckDB {:?} join", join.kind));
        }
        join.this = self.table(take(&mut join.this), ctes, sources)?;
        join.comments.clear();
        if join.kind == JoinKind::Inner {
            join.use_inner_keyword = true;
        }
        Ok((join, on))
    }

    /// A table of `FROM` or `JOIN`, written for HANA, its [`Source`] added to `sources`.
    fn table(
        &self,
        e: Expression,
        ctes: &[CteDef],
        sources: &mut Vec<Source>,
    ) -> Result<Expression> {
        let Expression::Table(t) = e else {
            return unsupported(format!("DuckDB {} in FROM", e.variant_name()));
        };
        let mut rest = (*t).clone();
        let mut base = TableRef::new("");
        for r in [&mut rest, &mut base] {
            r.name = Identifier::new("");
            r.schema = None;
            r.catalog = None;
            r.alias = None;
            r.alias_explicit_as = false;
            r.leading_comments.clear();
            r.trailing_comments.clear();
            r.span = None;
        }
        if rest != base {
            return unsupported("DuckDB table reference with options");
        }
        let catalog = t.catalog.as_ref().map(|i| i.name.as_str());
        let schema = t.schema.as_ref().map(|i| i.name.as_str());
        let name = t.name.name.as_str();
        let cte = match (catalog, schema) {
            (None, None) => ctes.iter().find(|c| c.name == key(name)),
            _ => None,
        };
        let mut out = TableRef::new("");
        let source = match cte {
            Some(cte) => {
                out.name = quoted(&cte.name);
                Source {
                    key: cte.name.clone(),
                    qualifier: cte.name.clone(),
                    columns: cte.columns.clone(),
                }
            }
            None => {
                let (schema, name) = self.hana_name(catalog, schema, name)?;
                let Some(schema) = self.catalog.schema(schema) else {
                    return unsupported("DuckDB table in a schema unknown to HANA");
                };
                let Some(table) = self.catalog.table(&schema, name) else {
                    return unsupported("DuckDB table unknown to HANA");
                };
                out.name = quoted(&table.name);
                out.schema = Some(quoted(&schema));
                Source {
                    key: key(&table.name),
                    qualifier: table.name,
                    columns: table.columns,
                }
            }
        };
        let source = match t.alias.as_ref().map(|a| key(&a.name)) {
            Some(alias) => {
                out.alias = Some(quoted(&alias));
                out.alias_explicit_as = true;
                Source {
                    key: alias.clone(),
                    qualifier: alias,
                    ..source
                }
            }
            None => source,
        };
        if sources.iter().any(|s| s.key == source.key) {
            return unsupported("DuckDB FROM with a table name used twice");
        }
        sources.push(source);
        Ok(Expression::Table(Box::new(out)))
    }

    /// The schema and name, as DuckDB wrote them, of a table that is not a `WITH` name, if it
    /// is in the HANA catalog.
    fn hana_name<'n>(
        &'n self,
        catalog: Option<&'n str>,
        schema: Option<&'n str>,
        name: &'n str,
    ) -> Result<(&'n str, &'n str)> {
        let alias = key(self.catalog_alias);
        match (catalog, schema, self.default_schema) {
            (Some(c), Some(s), _) if key(c) == alias => Ok((s, name)),
            // `x.t` with `x` the catalog alias would be that catalog's default schema.
            (None, Some(s), Some(_)) if key(s) != alias => Ok((s, name)),
            (None, None, Some(default)) => Ok((default, name)),
            _ => unsupported("DuckDB table outside the HANA catalog"),
        }
    }
}

impl Scope<'_> {
    /// A select-list item, appended to `items` with the name DuckDB gives its column (lower
    /// case), `*` and `t.*` expanded.
    fn item(&self, e: Expression, items: &mut Vec<(Expression, Option<String>)>) -> Result<()> {
        match e {
            Expression::Star(star) => {
                let Star {
                    ilike: None,
                    except: None,
                    replace: None,
                    rename: None,
                    table,
                    ..
                } = star
                else {
                    return unsupported("DuckDB * with options");
                };
                let sources: Vec<&Source> = match table {
                    None => self.sources.iter().collect(),
                    Some(t) => vec![self.source(&t.name)?],
                };
                for s in sources {
                    for c in &s.columns {
                        items.push((column(&s.qualifier, c), Some(key(c))));
                    }
                }
            }
            Expression::Alias(a) => {
                if !a.column_aliases.is_empty() {
                    return unsupported("DuckDB alias with a column list");
                }
                let name = key(&a.alias.name);
                items.push((self.expr(a.this, Clause::Other)?, Some(name)));
            }
            Expression::Column(c) => {
                let name = key(&c.name.name);
                items.push((self.column(*c, Clause::Other)?, Some(name)));
            }
            other => items.push((self.expr(other, Clause::Other)?, None)),
        }
        Ok(())
    }

    fn source(&self, qualifier: &str) -> Result<&Source> {
        let k = key(qualifier);
        match self.sources.iter().find(|s| s.key == k) {
            Some(s) => Ok(s),
            None => unsupported("DuckDB column of a table not in FROM"),
        }
    }

    fn column(&self, c: Column, clause: Clause) -> Result<Expression> {
        if c.join_mark {
            return unsupported("DuckDB (+) join marker");
        }
        let k = key(&c.name.name);
        let in_source = |s: &Source| -> Result<Option<Expression>> {
            let mut found = s.columns.iter().filter(|col| key(col) == k);
            match (found.next(), found.next()) {
                (Some(col), None) => Ok(Some(column(&s.qualifier, col))),
                (None, _) => Ok(None),
                (Some(_), Some(_)) => unsupported("DuckDB column name ambiguous by case on HANA"),
            }
        };
        let hit = match &c.table {
            Some(t) => in_source(self.source(&t.name)?)?,
            None => {
                if clause == Clause::OrderBy && self.aliases.contains(&k) {
                    return unsupported("DuckDB ORDER BY a select-list alias");
                }
                let mut hit = None;
                for s in self.sources {
                    if let Some(e) = in_source(s)? {
                        if hit.is_some() {
                            return unsupported("DuckDB column in more than one table");
                        }
                        hit = Some(e);
                    }
                }
                hit
            }
        };
        match hit {
            Some(e) => Ok(e),
            None => unsupported("DuckDB column unknown to HANA"),
        }
    }

    fn binary(&self, op: BinaryOp, clause: Clause) -> Result<Box<BinaryOp>> {
        Ok(Box::new(BinaryOp::new(
            self.expr(op.left, clause)?,
            self.expr(op.right, clause)?,
        )))
    }

    fn expr(&self, e: Expression, clause: Clause) -> Result<Expression> {
        Ok(match e {
            Expression::Column(c) => self.column(*c, clause)?,
            Expression::Literal(l) => match *l {
                Literal::String(s) => Expression::Literal(Box::new(Literal::String(s))),
                Literal::Number(n) if is_decimal(&n) => {
                    Expression::Literal(Box::new(Literal::Number(n)))
                }
                _ => return unsupported("DuckDB literal"),
            },
            Expression::Null(n) => Expression::Null(n),
            Expression::Eq(op) => Expression::Eq(self.binary(*op, clause)?),
            Expression::Neq(op) => Expression::Neq(self.binary(*op, clause)?),
            Expression::Lt(op) => Expression::Lt(self.binary(*op, clause)?),
            Expression::Lte(op) => Expression::Lte(self.binary(*op, clause)?),
            Expression::Gt(op) => Expression::Gt(self.binary(*op, clause)?),
            Expression::Gte(op) => Expression::Gte(self.binary(*op, clause)?),
            Expression::And(op) => Expression::And(self.binary(*op, clause)?),
            Expression::Or(op) => Expression::Or(self.binary(*op, clause)?),
            Expression::Not(op) => Expression::Not(Box::new(UnaryOp {
                this: self.expr(op.this, clause)?,
                inferred_type: None,
            })),
            Expression::IsNull(n) => Expression::IsNull(Box::new(IsNull {
                this: self.expr(n.this, clause)?,
                not: n.not,
                postfix_form: false,
            })),
            Expression::Paren(p) => Expression::Paren(Box::new(Paren {
                this: self.expr(p.this, clause)?,
                trailing_comments: Vec::new(),
            })),
            Expression::Placeholder(_) | Expression::Parameter(_) => {
                return unsupported("DuckDB parameter")
            }
            other => {
                return unsupported(format!(
                    "DuckDB {} expression (no verified HANA mapping)",
                    other.variant_name()
                ))
            }
        })
    }
}

/// A number literal DuckDB and HANA read alike: digits with at most one `.`.
fn is_decimal(n: &str) -> bool {
    let (int, frac) = n.split_once('.').unwrap_or((n, ""));
    !(int.is_empty() && frac.is_empty())
        && int.bytes().all(|b| b.is_ascii_digit())
        && frac.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_literals() {
        for n in ["1", "10.5", ".5", "5."] {
            assert!(is_decimal(n), "{n}");
        }
        for n in ["", ".", "1e10", "0x10", "1_000", "1.2.3", "-1"] {
            assert!(!is_decimal(n), "{n}");
        }
    }
}
