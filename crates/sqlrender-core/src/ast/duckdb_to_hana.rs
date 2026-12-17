//! DuckDB SQL pushed down to SAP HANA (see [`crate::translate_duckdb_to_hana()`]).
//!
//! The statement is parsed by polyglot's DuckDB reader and rebuilt node by node for polyglot's
//! HANA writer, which only generates (no transform runs). Only what is on the allow-list below
//! is rebuilt; anything else is [`TranslateError::Unsupported`], never passed through, because
//! the result on HANA must be DuckDB's:
//!
//! - one `SELECT`, with a `WITH` (not recursive) at the top: `FROM` with catalog tables and
//!   `WITH` names, either a comma list or a chain of `CROSS`, `INNER` and `LEFT` joins,
//!   `WHERE`, `GROUP BY` and `ORDER BY` (`WITH` queries: `FROM` and `WHERE` only);
//! - in the select list, columns, `*` and `t.*` only (a literal's or a condition's output type
//!   differs between the two);
//! - in conditions, column references, string literals, integer literals within `INTEGER`,
//!   decimal literals of at most 18 digits, `NULL`, the comparisons `=`, `<>`, `<`, `<=`, `>`,
//!   `>=`, `AND`, `OR`, `NOT`, `IS [NOT] NULL` and parentheses.
//!
//! ## Types
//!
//! DuckDB and HANA convert mixed operands differently: `varchar_col = 5` compares text on
//! DuckDB (the number becomes `VARCHAR`) and numbers on HANA. Every operand therefore has a
//! [`Class`]: a column's from its HANA type ([`HanaColumn::data_type`]), a literal's from its
//! kind. A comparison is translated only when both sides are of the same known class (`NULL`
//! compares with anything, a predicate with nothing); `AND`, `OR`, `NOT`, `WHERE` and `ON`
//! take predicates only (not a `BOOLEAN` column, which HANA does not read as one).
//!
//! ## Names
//!
//! DuckDB matches every name ignoring case, quoted or not; HANA matches a quoted name exactly.
//! Each table is resolved through the [`HanaCatalog`] to HANA's spelling of its schema, name
//! and columns, and every column reference is written qualified and quoted
//! (`"PERSON"."PERSON_ID"`), so HANA never resolves a name on its own. Names are compared in
//! ASCII lower case; a name DuckDB folds otherwise does not resolve, which fails closed. A
//! name that matches no column, or more than one, is unsupported. Table aliases, `WITH` names
//! and the columns of a `WITH` query are written in lower case, quoted.
//!
//! A table is `<catalog alias>.<schema>.<table>`, or, with a default schema, `<schema>.<table>`
//! or `<table>` (a one-part name is a `WITH` name first, as in DuckDB). Any other catalog
//! (DuckDB's own tables, `temp`, another attached database) is unsupported.
//!
//! A join's `ON` sees the tables to its left and its own, as in DuckDB.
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
    Alias, BinaryOp, Column, Cte, From, GroupBy, Identifier, IsNull, Join, JoinKind, Literal, Null,
    OrderBy, Ordered, Paren, Select, Star, TableRef, UnaryOp, Where, With,
};
use polyglot_sql::{Dialect, DialectType, Expression};
use std::collections::HashSet;

/// The HANA side of the names in a DuckDB statement: how HANA spells a schema, a table and
/// its columns, and the columns' types. DuckDB matches names ignoring case; HANA does not.
///
/// With a default schema, [`crate::translate_duckdb_to_hana()`] reads a one- or two-part
/// table name as a table of this catalog. DuckDB may read it otherwise: a session's temporary
/// table of that name comes first, and a two-part name may name a DuckDB catalog (`temp`,
/// `system`, `memory`, another attached database). The caller must make sure that cannot
/// happen, or pass no default schema.
pub trait HanaCatalog {
    /// Exact HANA spelling of a schema, or None if absent / ambiguous by case.
    fn schema(&self, name: &str) -> Option<String>;
    /// Exact HANA spelling of a table (in the schema as [`HanaCatalog::schema`] spells it)
    /// and its columns in declared order, or None if absent / ambiguous by case.
    fn table(&self, schema: &str, name: &str) -> Option<HanaTable>;
}

/// A HANA table as [`HanaCatalog::table`] gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HanaTable {
    /// The table's name as HANA spells it.
    pub name: String,
    /// Its columns, in declared order.
    pub columns: Vec<HanaColumn>,
}

/// A column of a [`HanaTable`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HanaColumn {
    /// The column's name as HANA spells it.
    pub name: String,
    /// HANA's `DATA_TYPE_NAME` of the column (`SYS.TABLE_COLUMNS`, `SYS.VIEW_COLUMNS`), such as
    /// `INTEGER` or `NVARCHAR`.
    pub data_type: String,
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

/// How names are compared: DuckDB's case-insensitive match, in ASCII.
fn key(name: &str) -> String {
    name.to_ascii_lowercase()
}

/// What an operand is, for comparisons: two operands compare alike on DuckDB and HANA only
/// when both are of the same known class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Numeric,
    String,
    Datetime,
    Boolean,
    /// A predicate (a comparison, `IS NULL`, `AND`, …): a condition, never an operand.
    Predicate,
    /// `NULL`: compares with anything.
    Null,
    /// A type without verified comparisons (`CHAR`, `ALPHANUM`, LOBs, …).
    Unknown,
}

/// The class of a HANA `DATA_TYPE_NAME`. `CHAR` and `NCHAR` (padding), `ALPHANUM` (compares
/// digits as numbers) and `SHORTTEXT` are not strings here.
fn class_of(data_type: &str) -> Class {
    match data_type.trim().to_ascii_uppercase().as_str() {
        "TINYINT" | "SMALLINT" | "INTEGER" | "BIGINT" | "DECIMAL" | "SMALLDECIMAL" | "REAL"
        | "DOUBLE" => Class::Numeric,
        "VARCHAR" | "NVARCHAR" => Class::String,
        "DATE" | "TIME" | "SECONDDATE" | "TIMESTAMP" => Class::Datetime,
        "BOOLEAN" => Class::Boolean,
        _ => Class::Unknown,
    }
}

fn comparable(a: Class, b: Class) -> bool {
    let known = |c| !matches!(c, Class::Unknown | Class::Predicate);
    (a == Class::Null && known(b)) || (b == Class::Null && known(a)) || (a == b && known(a))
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

/// A column as written for HANA, with its class.
#[derive(Clone)]
struct Col {
    name: String,
    class: Class,
}

/// A `WITH` query: its name and columns, as written for HANA (lower case).
struct CteDef {
    name: String,
    columns: Vec<Col>,
}

/// A table of a `FROM` clause: the name DuckDB matches it by ([`key`]), the qualifier written
/// for HANA, and its columns as written for HANA.
struct Source {
    key: String,
    qualifier: String,
    columns: Vec<Col>,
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

/// A `WITH` as the translation reads it, without its queries: anything else is unsupported.
fn plain_with(with: &With) -> bool {
    let mut rest = with.clone();
    rest.ctes.clear();
    rest.leading_comments.clear();
    rest == With {
        ctes: Vec::new(),
        recursive: false,
        leading_comments: Vec::new(),
        search: None,
    }
}

/// A `WITH` query as the translation reads it (`name AS (query)`), without its name and query.
fn plain_cte(cte: &Cte) -> bool {
    let mut rest = cte.clone();
    rest.alias = Identifier::new("");
    rest.this = Expression::Null(Null);
    rest.comments.clear();
    rest == Cte {
        alias: Identifier::new(""),
        this: Expression::Null(Null),
        columns: Vec::new(),
        materialized: None,
        key_expressions: Vec::new(),
        alias_first: true,
        comments: Vec::new(),
    }
}

/// A join as the translation reads it (`[INNER | LEFT [OUTER] | CROSS] JOIN t [ON …]` or a
/// comma), without its table, condition and kind.
fn plain_join(join: &Join) -> bool {
    let mut rest = join.clone();
    rest.this = Expression::Null(Null);
    rest.on = None;
    rest.kind = JoinKind::Inner;
    rest.use_inner_keyword = false;
    rest.use_outer_keyword = false;
    rest.comments.clear();
    rest == Join {
        this: Expression::Null(Null),
        on: None,
        using: Vec::new(),
        kind: JoinKind::Inner,
        use_inner_keyword: false,
        use_outer_keyword: false,
        deferred_condition: false,
        join_hint: None,
        match_condition: None,
        pivots: Vec::new(),
        comments: Vec::new(),
        nesting_group: 0,
        directed: false,
        nearest: None,
    }
}

/// A `*` as the translation reads it (`*` or `t.*`), without its table.
fn plain_star(star: &Star) -> bool {
    let mut rest = star.clone();
    rest.table = None;
    rest.trailing_comments.clear();
    rest.span = None;
    rest == Star {
        ilike: None,
        table: None,
        except: None,
        replace: None,
        rename: None,
        trailing_comments: Vec::new(),
        span: None,
    }
}

impl Translator<'_> {
    /// The top-level query, and its output column names (`c1` …).
    fn query(&self, s: Select) -> Result<(Select, Vec<Col>)> {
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
        if !plain_with(&with) {
            return unsupported("DuckDB recursive WITH or WITH option");
        }
        let mut ctes = Vec::with_capacity(with.ctes.len());
        for mut cte in std::mem::take(&mut with.ctes) {
            if !plain_cte(&cte) {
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

    /// One `SELECT` and its output columns: `c1` … at the top, else the names DuckDB gives
    /// its columns, in lower case.
    fn select(&self, p: Parts, ctes: &[CteDef], top: bool) -> Result<(Select, Vec<Col>)> {
        if !top && (p.group_by.is_some() || p.order_by.is_some() || !p.joins.is_empty()) {
            return unsupported("DuckDB WITH query with JOIN, GROUP BY or ORDER BY");
        }
        let Some(from) = p.from else {
            return unsupported("DuckDB SELECT without FROM");
        };
        let comma =
            from.expressions.len() > 1 || p.joins.iter().any(|j| j.kind == JoinKind::Implicit);
        let explicit = p.joins.iter().any(|j| j.kind != JoinKind::Implicit);
        if comma && explicit {
            // `FROM a, b JOIN c ON …` joins `b` and `c` first: `ON` cannot see `a`.
            return unsupported("DuckDB FROM mixing a comma list and JOIN");
        }
        let mut out = Select::new();
        let mut sources = Vec::new();
        let mut from_out = Vec::with_capacity(from.expressions.len());
        for e in from.expressions {
            from_out.push(self.table(e, ctes, &mut sources)?);
        }
        out.from = Some(From {
            expressions: from_out,
        });
        let no_aliases = HashSet::new();
        for join in p.joins {
            let mut join = self.join(join, ctes, &mut sources)?;
            if let Some(on) = join.on.take() {
                // The tables to the left of the join, and its own.
                let scope = Scope {
                    sources: &sources,
                    aliases: &no_aliases,
                };
                join.on = Some(scope.condition(on)?);
            }
            out.joins.push(join);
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

        let mut items = Vec::new();
        for item in p.expressions {
            scope.item(item, &mut items)?;
        }
        let mut names: Vec<Col> = Vec::with_capacity(items.len());
        for (i, (e, col)) in items.into_iter().enumerate() {
            let col = if top {
                Col {
                    name: format!("c{}", i + 1),
                    ..col
                }
            } else if names.iter().any(|n| n.name == col.name) {
                return unsupported("DuckDB WITH query with a column name used twice");
            } else {
                col
            };
            out.expressions.push(Expression::Alias(Box::new(Alias::new(
                e,
                quoted(&col.name),
            ))));
            names.push(col);
        }

        if let Some(w) = p.where_clause {
            out.where_clause = Some(Where {
                this: scope.condition(w.this)?,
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
                exprs.push(scope.expr(e, Clause::Other)?.0);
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
                let this = scope.expr(ord.this, Clause::OrderBy)?.0;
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

    /// A join with its table written for HANA, its condition still as DuckDB wrote it.
    fn join(&self, mut join: Join, ctes: &[CteDef], sources: &mut Vec<Source>) -> Result<Join> {
        let kind_ok = match join.kind {
            JoinKind::Implicit | JoinKind::Cross => join.on.is_none(),
            JoinKind::Inner | JoinKind::Left => join.on.is_some(),
            _ => false,
        };
        if !plain_join(&join) || !kind_ok {
            return unsupported(format!("DuckDB {:?} join", join.kind));
        }
        join.this = self.table(take(&mut join.this), ctes, sources)?;
        join.comments.clear();
        if join.kind == JoinKind::Inner {
            join.use_inner_keyword = true;
        }
        Ok(join)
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
                    columns: table
                        .columns
                        .into_iter()
                        .map(|c| Col {
                            class: class_of(&c.data_type),
                            name: c.name,
                        })
                        .collect(),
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
    /// case) and its class, `*` and `t.*` expanded. Only columns: the output type of anything
    /// else (a literal, a condition) is not the same on HANA.
    fn item(&self, e: Expression, items: &mut Vec<(Expression, Col)>) -> Result<()> {
        match e {
            Expression::Star(star) => {
                if !plain_star(&star) {
                    return unsupported("DuckDB * with options");
                }
                let sources: Vec<&Source> = match &star.table {
                    None => self.sources.iter().collect(),
                    Some(t) => vec![self.source(&t.name)?],
                };
                for s in sources {
                    for c in &s.columns {
                        let col = Col {
                            name: key(&c.name),
                            class: c.class,
                        };
                        items.push((column(&s.qualifier, &c.name), col));
                    }
                }
            }
            Expression::Alias(a) => {
                if !a.column_aliases.is_empty() {
                    return unsupported("DuckDB alias with a column list");
                }
                let name = key(&a.alias.name);
                let Expression::Column(c) = a.this else {
                    return unsupported("DuckDB select-list item other than a column");
                };
                let (e, class) = self.column(*c, Clause::Other)?;
                items.push((e, Col { name, class }));
            }
            Expression::Column(c) => {
                let name = key(&c.name.name);
                let (e, class) = self.column(*c, Clause::Other)?;
                items.push((e, Col { name, class }));
            }
            _ => return unsupported("DuckDB select-list item other than a column"),
        }
        Ok(())
    }

    fn source(&self, qualifier: &str) -> Result<&Source> {
        let k = key(qualifier);
        match self.sources.iter().find(|s| s.key == k) {
            Some(s) => Ok(s),
            None => unsupported("DuckDB column of a table not in scope"),
        }
    }

    fn column(&self, c: Column, clause: Clause) -> Result<(Expression, Class)> {
        if c.join_mark {
            return unsupported("DuckDB (+) join marker");
        }
        let k = key(&c.name.name);
        let in_source = |s: &Source| -> Result<Option<(Expression, Class)>> {
            let mut found = s.columns.iter().filter(|col| key(&col.name) == k);
            match (found.next(), found.next()) {
                (Some(col), None) => Ok(Some((column(&s.qualifier, &col.name), col.class))),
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

    /// A condition (`WHERE`, `ON`, an operand of `AND`, `OR`, `NOT`).
    fn condition(&self, e: Expression) -> Result<Expression> {
        match self.expr(e, Clause::Other)? {
            (e, Class::Predicate) => Ok(e),
            _ => unsupported("DuckDB condition that is not a predicate"),
        }
    }

    /// A comparison of two operands of the same class.
    fn comparison(&self, op: BinaryOp) -> Result<Box<BinaryOp>> {
        let (left, l) = self.expr(op.left, Clause::Other)?;
        let (right, r) = self.expr(op.right, Clause::Other)?;
        if !comparable(l, r) {
            return unsupported(format!(
                "DuckDB comparison of {l:?} and {r:?} (DuckDB and HANA convert differently)"
            ));
        }
        Ok(Box::new(BinaryOp::new(left, right)))
    }

    fn logical(&self, op: BinaryOp) -> Result<Box<BinaryOp>> {
        Ok(Box::new(BinaryOp::new(
            self.condition(op.left)?,
            self.condition(op.right)?,
        )))
    }

    fn expr(&self, e: Expression, clause: Clause) -> Result<(Expression, Class)> {
        match e {
            Expression::Column(c) => self.column(*c, clause),
            Expression::Literal(l) => match *l {
                Literal::String(s) => Ok((
                    Expression::Literal(Box::new(Literal::String(s))),
                    Class::String,
                )),
                Literal::Number(n) if is_number(&n) => Ok((
                    Expression::Literal(Box::new(Literal::Number(n))),
                    Class::Numeric,
                )),
                _ => unsupported("DuckDB literal outside INTEGER or 18 decimal digits"),
            },
            Expression::Null(n) => Ok((Expression::Null(n), Class::Null)),
            Expression::Eq(op) => boolean(Expression::Eq(self.comparison(*op)?)),
            Expression::Neq(op) => boolean(Expression::Neq(self.comparison(*op)?)),
            Expression::Lt(op) => boolean(Expression::Lt(self.comparison(*op)?)),
            Expression::Lte(op) => boolean(Expression::Lte(self.comparison(*op)?)),
            Expression::Gt(op) => boolean(Expression::Gt(self.comparison(*op)?)),
            Expression::Gte(op) => boolean(Expression::Gte(self.comparison(*op)?)),
            Expression::And(op) => boolean(Expression::And(self.logical(*op)?)),
            Expression::Or(op) => boolean(Expression::Or(self.logical(*op)?)),
            Expression::Not(op) => boolean(Expression::Not(Box::new(UnaryOp {
                this: self.condition(op.this)?,
                inferred_type: None,
            }))),
            Expression::IsNull(n) => boolean(Expression::IsNull(Box::new(IsNull {
                this: self.expr(n.this, clause)?.0,
                not: n.not,
                postfix_form: false,
            }))),
            Expression::Paren(p) => {
                let (this, class) = self.expr(p.this, clause)?;
                Ok((
                    Expression::Paren(Box::new(Paren {
                        this,
                        trailing_comments: Vec::new(),
                    })),
                    class,
                ))
            }
            Expression::Placeholder(_) | Expression::Parameter(_) => {
                unsupported("DuckDB parameter")
            }
            other => unsupported(format!(
                "DuckDB {} expression (no verified HANA mapping)",
                other.variant_name()
            )),
        }
    }
}

/// A predicate's translation.
fn boolean(e: Expression) -> Result<(Expression, Class)> {
    Ok((e, Class::Predicate))
}

/// A number literal of the same type on DuckDB and HANA: an integer within `INTEGER`
/// (DuckDB's type for it; a larger one is `BIGINT` or `HUGEINT`), or a decimal of at most 18
/// digits (DuckDB's widest `DECIMAL` of 64 bits).
fn is_number(n: &str) -> bool {
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    match n.split_once('.') {
        None => !n.is_empty() && digits(n) && n.parse::<i32>().is_ok(),
        Some((int, frac)) => {
            let int = int.trim_start_matches('0');
            n != "." && digits(int) && digits(frac) && int.len() + frac.len() <= 18
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_literals() {
        for n in [
            "1",
            "2147483647",
            "10.5",
            ".5",
            "5.",
            "0.000000000000000001",
            "1234567890.12345678",
        ] {
            assert!(is_number(n), "{n}");
        }
        for n in [
            "",
            ".",
            "2147483648",
            "99999999999",
            "1e10",
            "0x10",
            "1_000",
            "1.2.3",
            "-1",
            "1234567890.123456789",
        ] {
            assert!(!is_number(n), "{n}");
        }
    }

    #[test]
    fn classes() {
        assert_eq!(class_of("NVARCHAR"), Class::String);
        assert_eq!(class_of("integer"), Class::Numeric);
        assert_eq!(class_of("ALPHANUM"), Class::Unknown);
        assert_eq!(class_of("CHAR"), Class::Unknown);
        assert!(comparable(Class::Numeric, Class::Null));
        assert!(!comparable(Class::String, Class::Numeric));
        assert!(!comparable(Class::Unknown, Class::Unknown));
        assert!(!comparable(Class::Predicate, Class::Predicate));
        assert!(!comparable(Class::Null, Class::Predicate));
        assert!(comparable(Class::Boolean, Class::Boolean));
    }
}
