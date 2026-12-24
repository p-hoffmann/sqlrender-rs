use super::build::{both, cast, column, int, is_number, is_zero, number, quoted, take, text};
use super::params::dollar_index;
use super::scope::{Clause, Col, CteDef, Mode, Parts, Pending, Scope, Source, Translator};
use super::Result;
use crate::engine::label::class;
use crate::engine::overrides::{OverrideConstruct, OverrideRule};
use crate::engine::semantics::{Fold, Match};
use crate::engine::types::{NType, Operand, Typed};
use crate::engine::{OutputNames, Table};
use polyglot_sql::expressions::{
    AggFunc, Alias, Cte, DataType, From, GroupBy, Having, Identifier, Join, JoinKind, Limit,
    Literal, Null, Offset, OrderBy, Ordered, Parameter, Placeholder, Select, Star, Subquery,
    TableRef, Where, With,
};
use polyglot_sql::traversal::ExpressionWalk;
use polyglot_sql::Expression;
use std::collections::HashSet;

/// A `WITH` as the translation reads it, without its queries: anything else is unsupported.
pub(super) fn plain_with(with: &With) -> bool {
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
pub(super) fn plain_cte(cte: &Cte) -> bool {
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

/// `CROSS JOIN this`.
fn cross_join(this: Expression) -> Join {
    Join {
        this,
        on: None,
        using: Vec::new(),
        kind: JoinKind::Cross,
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

/// Whether the translated `e` reads a column of any of `sources` (a column written with its
/// qualifier, as every translated column is).
fn reads_any(e: &Expression, sources: &[Source]) -> bool {
    e.contains(|e| {
        matches!(e, Expression::Column(c)
            if c.table.as_ref().is_some_and(|t| sources.iter().any(|s| s.qualifier == t.name)))
    })
}

/// A join as the translation reads it (`[INNER | LEFT [OUTER] | FULL [OUTER] | CROSS] JOIN t
/// [ON …]` or a comma), without its table, condition and kind.
pub(super) fn plain_join(join: &Join) -> bool {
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
pub(super) fn plain_star(star: &Star) -> bool {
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

/// An aggregate as the translation reads it (`f(x)`), without its argument.
pub(super) fn plain_agg(agg: &AggFunc) -> bool {
    let mut rest = agg.clone();
    rest.this = Expression::Null(Null);
    rest.name = None;
    rest.inferred_type = None;
    rest == AggFunc {
        this: Expression::Null(Null),
        distinct: false,
        filter: None,
        order_by: Vec::new(),
        name: None,
        ignore_nulls: None,
        having_max: None,
        limit: None,
        inferred_type: None,
    }
}

/// A non-negative integer literal within `INTEGER` (`LIMIT`, `OFFSET`).
pub(super) fn row_count(e: &Expression) -> bool {
    matches!(e, Expression::Literal(l) if matches!(l.as_ref(), Literal::Number(n) if is_number(n) && !n.contains('.')))
}

impl Translator<'_> {
    /// A `FULL JOIN` the translation takes (see "Joins"): where the pair's override declines
    /// it, not in a subquery that may be correlated (`in_subquery`: the source may decorrelate
    /// through the join), nor with a subquery in its `ON`.
    pub(super) fn full_join_ok(&self, join: &Join, in_subquery: bool) -> Result<()> {
        let rule = self
            .pair
            .override_rule(OverrideConstruct::FullJoinDecorrelation);
        if !matches!(rule, Some(OverrideRule::Decline(_))) {
            return Ok(());
        }
        if in_subquery {
            return self.decline("FULL JOIN in an IN or EXISTS subquery");
        }
        let subquery =
            |e: &Expression| matches!(e, Expression::Select(_) | Expression::Subquery(_));
        if join.on.as_ref().is_some_and(|on| on.contains(subquery)) {
            return self.decline("subquery in a FULL JOIN condition");
        }
        Ok(())
    }

    /// Whether both engines run a `FULL JOIN` on `on`, its condition as the source wrote it
    /// (`QueryRules::full_join_any_condition`): any condition where both do; else one without
    /// a column (a constant), or with an `=` among its top-level `AND` terms whose one side
    /// reads the joined table (the last of `sources`) only and the other the tables to its
    /// left only, each column qualified and no subquery in it.
    pub(super) fn full_join_runs(&self, on: Option<&Expression>, sources: &[Source]) -> bool {
        let (from, to) = (&self.pair.from.queries, &self.pair.to.queries);
        if from.full_join_any_condition && to.full_join_any_condition {
            return true;
        }
        let Some(on) = on else {
            return true;
        };
        let column = |e: &Expression| matches!(e, Expression::Column(_));
        if !on.contains(column) {
            return true;
        }
        let Some((joined, left)) = sources.split_last() else {
            return false;
        };
        // The side the columns of `e` read: `Some(true)` the joined table only, `Some(false)`
        // the tables to its left only; `None` for no column, both sides, an unqualified or
        // unknown qualifier, or a subquery.
        let side = |e: &Expression| -> Option<bool> {
            if e.contains(|x| matches!(x, Expression::Select(_) | Expression::Subquery(_))) {
                return None;
            }
            let mut seen = None;
            for c in e.find_all(column) {
                let Expression::Column(c) = c else {
                    continue;
                };
                let key = self.key(&c.table.as_ref()?.name);
                let here = if key == joined.key {
                    true
                } else if left.iter().any(|s| s.key == key) {
                    false
                } else {
                    return None;
                };
                if seen.is_some_and(|s| s != here) {
                    return None;
                }
                seen = Some(here);
            }
            seen
        };
        let mut terms = vec![on];
        while let Some(term) = terms.pop() {
            match term {
                Expression::Paren(p) => terms.push(&p.this),
                Expression::And(op) => {
                    terms.push(&op.left);
                    terms.push(&op.right);
                }
                Expression::Eq(op)
                    if matches!(
                        (side(&op.left), side(&op.right)),
                        (Some(a), Some(b)) if a != b
                    ) =>
                {
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    /// The top-level query, and its output columns (named as [`OutputNames`] says).
    pub(super) fn query(&self, s: Select) -> Result<(Select, Vec<Col>)> {
        let mut parts = self.parts(s)?;
        let mut ctes = Vec::new();
        let with = match parts.with.take() {
            None => None,
            Some(with) => Some(self.with(with, &mut ctes)?),
        };
        let (mut out, names, _) = self.select(parts, &ctes, Mode::Top, None)?;
        out.with = with;
        Ok((out, names))
    }

    pub(super) fn with(&self, mut with: With, defs: &mut Vec<CteDef>) -> Result<With> {
        if !plain_with(&with) {
            return self.decline("recursive WITH or WITH option");
        }
        let mut ctes = Vec::with_capacity(with.ctes.len());
        for mut cte in std::mem::take(&mut with.ctes) {
            if !plain_cte(&cte) {
                return self.decline("WITH query with a column list or options");
            }
            let name = self.key(&cte.alias.name);
            if defs.iter().any(|d| d.name == name) {
                return self.decline("WITH name used twice");
            }
            let Expression::Select(body) = take(&mut cte.this) else {
                return self.decline("WITH query other than SELECT");
            };
            let body = self.parts(*body)?;
            if body.with.is_some() {
                return self.decline("nested WITH");
            }
            let (body, columns, order) = self.select(body, defs, Mode::Cte, None)?;
            cte.alias = quoted(&name);
            cte.this = Expression::Select(Box::new(body));
            cte.comments.clear();
            ctes.push(cte);
            defs.push(CteDef {
                name,
                columns,
                order,
            });
        }
        with.ctes = ctes;
        with.leading_comments.clear();
        Ok(with)
    }

    /// One `SELECT` and its output columns: at the top as [`OutputNames`] says, else the names
    /// the source gives its columns ([`Translator::key`]). One level of the recursion through subqueries: on a new
    /// stack segment if little is left (see `stack.rs`).
    pub(super) fn select(
        &self,
        p: Parts,
        ctes: &[CteDef],
        mode: Mode,
        outer: Option<&Scope<'_, '_>>,
    ) -> Result<(Select, Vec<Col>, Vec<Pending>)> {
        crate::stack::grow(|| self.select_at(p, ctes, mode, outer))
    }

    pub(super) fn select_at(
        &self,
        p: Parts,
        ctes: &[CteDef],
        mode: Mode,
        outer: Option<&Scope<'_, '_>>,
    ) -> Result<(Select, Vec<Col>, Vec<Pending>)> {
        if p.with.is_some() {
            return self.decline("WITH in a subquery");
        }
        if matches!(mode, Mode::In | Mode::Exists)
            && (p.order_by.is_some() || p.limit.is_some() || p.offset.is_some())
        {
            return self.decline("ORDER BY or LIMIT in an IN or EXISTS subquery");
        }
        let Some(from) = p.from else {
            return self.decline("SELECT without FROM");
        };
        let comma =
            from.expressions.len() > 1 || p.joins.iter().any(|j| j.kind == JoinKind::Implicit);
        let explicit = p.joins.iter().any(|j| j.kind != JoinKind::Implicit);
        // Whether this SELECT keeps the order of rows of its one table (see "Inner order"):
        // only projection and WHERE, without a subquery.
        let window_or_aggregate = |e: &Expression| {
            matches!(
                e,
                Expression::Count(_)
                    | Expression::Sum(_)
                    | Expression::Avg(_)
                    | Expression::Min(_)
                    | Expression::Max(_)
                    | Expression::WindowFunction(_)
            )
        };
        let subquery = |e: &Expression| {
            matches!(
                e,
                Expression::Select(_) | Expression::Subquery(_) | Expression::Exists(_)
            )
        };
        let keeps_order = from.expressions.len() == 1
            && p.joins.is_empty()
            && !p.distinct
            && p.group_by.is_none()
            && p.having.is_none()
            && !p
                .expressions
                .iter()
                .any(|e| e.contains(window_or_aggregate) || e.contains(subquery))
            // The source may plan an IN, EXISTS or scalar subquery as a join (SEMI, ANTI,
            // MARK), which may reorder the rows.
            && !p.where_clause.as_ref().is_some_and(|w| w.this.contains(subquery));
        // A comma list mixed with JOIN (see "Joins"): where the source binds a comma looser
        // than JOIN, each comma item and the joins after it are one group, the groups crossed;
        // written as one chain, the groups after the first each from a CROSS JOIN.
        let mixed = comma && explicit;
        if mixed && !self.pair.comma_groups_joins() {
            return self.decline("FROM mixing a comma list and JOIN");
        }
        let mut out = Select::new();
        let mut sources = Vec::new();
        let mut from_out = Vec::with_capacity(from.expressions.len());
        // Where the sources of the current group begin.
        let mut group = 0;
        for (i, e) in from.expressions.into_iter().enumerate() {
            if mixed && i > 0 {
                group = sources.len();
                let this = self.table(e, ctes, &mut sources)?;
                out.joins.push(cross_join(this));
            } else {
                from_out.push(self.table(e, ctes, &mut sources)?);
            }
        }
        out.from = Some(From {
            expressions: from_out,
        });
        let no_aliases = HashSet::new();
        for mut join in p.joins {
            if mixed && join.kind == JoinKind::Implicit {
                group = sources.len();
                join.kind = JoinKind::Cross;
            }
            let full = join.kind == JoinKind::Full;
            if full {
                if group > 0 {
                    // `a, b FULL JOIN c` extends `b FULL JOIN c` once for each row of `a`; the
                    // chain `a CROSS JOIN b FULL JOIN c` extends `c` once.
                    return self.decline("FULL JOIN after a comma in FROM");
                }
                self.full_join_ok(&join, outer.is_some())?;
            }
            let mut join = self.join(join, ctes, &mut sources)?;
            if full && !self.full_join_runs(join.on.as_ref(), &sources) {
                let queries = &self.pair.from.queries;
                let engine = if queries.full_join_any_condition {
                    self.to_name()
                } else {
                    self.source_display()
                };
                return self.decline(format_args!(
                    "FULL JOIN without an = of the joined table and the tables to its left in \
                     its ON ({engine} runs a FULL JOIN only on a merge- or hash-joinable \
                     condition)"
                ));
            }
            if let Some(on) = join.on.take() {
                // The tables to the left of the join, and its own.
                let scope = Scope {
                    tr: self,
                    ctes,
                    sources: &sources,
                    aliases: &no_aliases,
                    items: &[],
                    keys: None,
                    has_star: false,
                    outer,
                };
                let on = scope.condition(on)?;
                // The source (DuckDB) reads a table of an earlier group in `ON` as a lateral
                // reference (an error under an outer join): only the group's own tables are
                // accepted.
                if group > 0 && reads_any(&on, &sources[..group]) {
                    return self.decline("JOIN … ON reading a table before a comma in FROM");
                }
                join.on = Some(on);
            }
            out.joins.push(join);
        }

        let aliases: HashSet<String> = p
            .expressions
            .iter()
            .filter_map(|e| match e {
                Expression::Alias(a) => {
                    let alias = self.key(&a.alias.name);
                    match &a.this {
                        Expression::Column(c) if self.key(&c.name.name) == alias => None,
                        _ => Some(alias),
                    }
                }
                _ => None,
            })
            .collect();
        let items: Vec<(String, Expression)> = p
            .expressions
            .iter()
            .filter_map(|e| match e {
                Expression::Alias(a) => Some((self.key(&a.alias.name), a.this.clone())),
                Expression::Column(c) => Some((self.key(&c.name.name), e.clone())),
                _ => None,
            })
            .collect();
        let has_star = p
            .expressions
            .iter()
            .any(|e| matches!(e, Expression::Star(_)));
        // GROUP BY first: its expressions tell which orders are total (see `Scope::total`).
        let (group_by, keys_exact) = match p.group_by {
            None => (None, false),
            Some(g) => {
                let pre = Scope {
                    tr: self,
                    ctes,
                    sources: &sources,
                    aliases: &aliases,
                    items: &items,
                    keys: None,
                    has_star,
                    outer,
                };
                let (exprs, exact) = pre.group_by(g)?;
                (Some(exprs), exact)
            }
        };
        let scope = Scope {
            tr: self,
            ctes,
            sources: &sources,
            aliases: &aliases,
            items: &items,
            // Only keys equal in value exactly when equal in bits (see `Scope::total`).
            keys: group_by.as_deref().filter(|_| keys_exact),
            has_star,
            outer,
        };

        if mode == Mode::Exists {
            // EXISTS reads whether there is a row, not the select list; only items that cannot
            // change the number of rows (no aggregate) are accepted.
            // The columns must still resolve, as the source binds them.
            for item in &p.expressions {
                match item {
                    Expression::Star(star) if plain_star(star) && star.table.is_none() => {}
                    Expression::Literal(_) => {}
                    Expression::Column(c) => {
                        scope.column((**c).clone(), Clause::Other)?;
                    }
                    _ => {
                        return self
                            .decline("EXISTS select list other than *, a literal or columns")
                    }
                }
            }
            out.expressions.push(number("1"));
        }
        let mut names: Vec<Col> = Vec::new();
        if mode != Mode::Exists {
            let mut items = Vec::new();
            for item in p.expressions {
                scope.item(item, mode, &mut items)?;
            }
            if mode == Mode::In && items.len() != 1 {
                return self.decline("IN subquery of other than one column");
            }
            // A target decimal value reaching an output column unchanged is written without its
            // `CAST(… AS DOUBLE)` (see "Errors" above). Not under DISTINCT (the target would tell
            // apart decimals the source reads as one DOUBLE), nor a grouped column outside an
            // aggregate (it must stay as `GROUP BY` writes it), nor in an `IN` subquery (compared).
            let bare_ok = matches!(mode, Mode::Top | Mode::Cte) && !p.distinct;
            let grouped = group_by.is_some();
            for (i, (e, col)) in items.into_iter().enumerate() {
                let (e, bare) = match bare_ok.then(|| scope.bare_decimal(&e, grouped)).flatten() {
                    Some(bare) => (bare, true),
                    None => (e, false),
                };
                // Every output column passes here, `*` and `t.*` expanded included.
                // A source timestamp that is a target date (`date_trunc`'s) is returned as each
                // engine's own type.
                if mode == Mode::Top && midnight(&col.op) {
                    return self.decline(format_args!(
                        "TIMESTAMP of date_trunc as an output column (a DATE on {})",
                        self.to_name()
                    ));
                }
                if p.distinct && !self.pair.groups(&col.op).agrees() {
                    return self.decline(format_args!("DISTINCT on {:?}", class(&col.op)));
                }
                let col = match mode {
                    Mode::Top => {
                        let name = match self.output {
                            OutputNames::AsWritten if !col.name.is_empty() => col.name.clone(),
                            _ => format!("c{}", i + 1),
                        };
                        Col { name, ..col }
                    }
                    _ if names.iter().any(|n| n.name == col.name) => {
                        return self.decline("WITH query with a column name used twice")
                    }
                    _ => col,
                };
                out.expressions.push(Expression::Alias(Box::new(Alias::new(
                    e,
                    quoted(&col.name),
                ))));
                // A WITH query's bare DECIMAL column is cast again where it is read.
                names.push(Col {
                    as_double: bare,
                    ..col
                });
            }
        }
        out.distinct = p.distinct;

        if let Some(w) = p.where_clause {
            out.where_clause = Some(Where {
                this: scope.condition(w.this)?,
            });
        }
        if let Some(exprs) = &group_by {
            out.group_by = Some(GroupBy {
                expressions: exprs.clone(),
                all: None,
                totals: false,
                comments: Vec::new(),
            });
        }
        if let Some(h) = p.having {
            out.having = Some(Having {
                this: scope.condition_in(h.this, Clause::Having)?,
                comments: Vec::new(),
            });
        }
        let mut order = Vec::new();
        if let Some(o) = p.order_by {
            if o.siblings {
                return self.decline("ORDER SIBLINGS BY");
            }
            for mut ord in o.expressions {
                // A bare alias is the select item it names (see "Select-list aliases").
                let clause = match scope.alias_item(&ord.this, Clause::OrderBy)? {
                    Some(item) => {
                        ord.this = item;
                        Clause::Other
                    }
                    None => Clause::OrderBy,
                };
                order.push(scope.ordered(ord, clause)?);
            }
        }
        match (p.limit, p.offset) {
            (None, None) => {}
            (Some(limit), offset) => {
                if limit.percent || !row_count(&limit.this) {
                    return self.decline("LIMIT other than an INTEGER literal");
                }
                // Rows equal in the order may be cut either way, by either engine: the order
                // must be total (see `Scope::total`), or rows equal in it must be equal in every
                // output column, bit for bit (`Pair::same_bits`: not a float, -0.0 and 0.0 being
                // equal). `LIMIT 0` returns no row either way.
                let by: Vec<&Expression> = order.iter().map(|o| &o.this).collect();
                let outputs = || {
                    out.expressions.iter().map(|e| match e {
                        Expression::Alias(a) => &a.this,
                        e => e,
                    })
                };
                let identical = || {
                    names.iter().all(|c| self.pair.same_bits(&c.op))
                        && outputs().all(|e| by.contains(&e))
                };
                let total = !by.is_empty() && (scope.total(&by) || identical());
                if !total && !is_zero(&limit.this) {
                    return self
                        .decline("LIMIT or OFFSET without an ORDER BY that orders every row");
                }
                out.limit = Some(Limit {
                    this: limit.this,
                    percent: false,
                    comments: Vec::new(),
                });
                if let Some(offset) = offset {
                    if offset.rows.is_some() || !row_count(&offset.this) {
                        return self.decline("OFFSET other than an INTEGER literal");
                    }
                    out.offset = Some(Offset {
                        this: offset.this,
                        rows: None,
                    });
                }
            }
            (None, Some(_)) => return self.decline("OFFSET without LIMIT"),
        }
        // An order of its table that this SELECT keeps: hoisted (see "Inner order").
        let inner: Vec<&Source> = sources.iter().filter(|s| !s.order.is_empty()).collect();
        if order.is_empty() && !inner.is_empty() && !matches!(mode, Mode::In | Mode::Exists) {
            if !(keeps_order && inner.len() == 1) {
                return self.decline(
                    "ORDER BY of a WITH query or derived table whose order the query reading it \
                     does not keep",
                );
            }
            let s = inner[0];
            for o in &s.order {
                let Some(i) = o.column else {
                    return self.decline(
                        "ORDER BY of a WITH query or derived table on other than its output \
                         columns",
                    );
                };
                let by = column(&s.qualifier, &s.columns[i]);
                let mut item = if o.desc {
                    Ordered::desc(by)
                } else {
                    Ordered::asc(by)
                };
                item.nulls_first = match self.pair.nulls(o.desc, Some(o.nulls_first)) {
                    Ok(nulls_first) => nulls_first,
                    Err(message) => return self.declined(message),
                };
                order.push(item);
            }
        }
        // A WITH query's or derived table's order, its own or kept from its table, passes to
        // the query reading it, on its output columns (see "Inner order"); it is written here
        // too under a LIMIT, which it decides.
        let pending: Vec<Pending> = if mode == Mode::Cte {
            order
                .iter()
                .map(|o| Pending {
                    column: out.expressions.iter().position(|e| match e {
                        Expression::Alias(a) => a.this == o.this,
                        e => *e == o.this,
                    }),
                    desc: o.desc,
                    // Unwritten: the default both engines share.
                    nulls_first: o.nulls_first.unwrap_or(self.pair.from.nulls.first(o.desc)),
                })
                .collect()
        } else {
            Vec::new()
        };
        if !order.is_empty() && (mode == Mode::Top || out.limit.is_some()) {
            out.order_by = Some(OrderBy {
                expressions: order,
                siblings: false,
                comments: Vec::new(),
            });
        }
        Ok((out, names, pending))
    }

    /// A join with its table written for the target, its condition still as the source wrote
    /// it.
    pub(super) fn join(
        &self,
        mut join: Join,
        ctes: &[CteDef],
        sources: &mut Vec<Source>,
    ) -> Result<Join> {
        let kind_ok = match join.kind {
            JoinKind::Implicit | JoinKind::Cross => join.on.is_none(),
            JoinKind::Inner | JoinKind::Left | JoinKind::Full => join.on.is_some(),
            _ => false,
        };
        if !join.using.is_empty() {
            return self.decline("JOIN … USING");
        }
        if !plain_join(&join) || !kind_ok {
            return self.decline(format_args!("{:?} join", join.kind));
        }
        join.this = self.table(take(&mut join.this), ctes, sources)?;
        join.comments.clear();
        match join.kind {
            JoinKind::Inner => join.use_inner_keyword = true,
            JoinKind::Full => join.use_outer_keyword = true,
            _ => {}
        }
        Ok(join)
    }

    /// A table of `FROM` or `JOIN`, written for the target, its [`Source`] added to `sources`:
    /// each catalog column of the source type the catalog gives, else as the view shows the
    /// source its target type.
    pub(super) fn table(
        &self,
        e: Expression,
        ctes: &[CteDef],
        sources: &mut Vec<Source>,
    ) -> Result<Expression> {
        let t = match e {
            Expression::Table(t) => t,
            Expression::Subquery(s) => return self.derived(*s, ctes, sources),
            e => return self.decline(format_args!("{} in FROM", e.variant_name())),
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
            return self.decline("table reference with options");
        }
        let catalog = t.catalog.as_ref().map(|i| i.name.as_str());
        let schema = t.schema.as_ref().map(|i| i.name.as_str());
        let name = t.name.name.as_str();
        let cte = match (catalog, schema) {
            (None, None) => ctes.iter().find(|c| c.name == self.key(name)),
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
                    order: cte.order.clone(),
                }
            }
            None => {
                let (schema, name) = self.catalog_name(catalog, schema, name)?;
                // A schema the caller names (the default) is the catalog's as it is; one the
                // source wrote is found as the source reads it (`catalog_lookup`).
                let found = match &t.schema {
                    Some(written) => self.catalog_lookup(
                        "schema",
                        schema,
                        written.quoted,
                        |n| self.catalog.schema(n),
                        |s: &String| s.as_str(),
                    )?,
                    None => self.catalog.schema(schema),
                };
                let Some(schema) = found else {
                    return self.decline(format_args!(
                        "table in a schema unknown to {}",
                        self.to_name()
                    ));
                };
                let table = self.catalog_lookup(
                    "table",
                    name,
                    t.name.quoted,
                    |n| self.catalog.table(&schema, n),
                    |t: &Table| t.name.as_str(),
                )?;
                let Some(table) = table else {
                    return self.decline(format_args!("table unknown to {}", self.to_name()));
                };
                out.name = quoted(&table.name);
                out.schema = Some(quoted(&schema));
                let column_type = self.pair.to.column_type;
                Source {
                    key: self.key(&table.name),
                    qualifier: table.name,
                    columns: table
                        .columns
                        .into_iter()
                        .map(|c| {
                            // The source's own type where the catalog gives it (the source
                            // reads its own table of the same name), else the view's.
                            let dst = column_type(&c.target_type);
                            let typed = match c.source_type {
                                Some(src) => Typed {
                                    src,
                                    dst,
                                    cast_dst: None,
                                },
                                None => Typed::column(self.view, dst),
                            };
                            Col {
                                name: c.name,
                                as_double: typed.cast_dst.is_some(),
                                op: Operand::Typed(typed),
                            }
                        })
                        .collect(),
                    order: Vec::new(),
                }
            }
        };
        let source = match t.alias.as_ref().map(|a| self.key(&a.name)) {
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
            return self.decline("FROM with a table name used twice");
        }
        sources.push(source);
        Ok(Expression::Table(Box::new(out)))
    }

    /// A subquery in `FROM` (a derived table), written for the target, its [`Source`] added to
    /// `sources`. It is read as a `WITH` query is (its columns named, their operands kept), in
    /// a scope of its own: the source may let it read the tables around it (a lateral join),
    /// and a name it does not find among its own tables is unsupported.
    pub(super) fn derived(
        &self,
        s: Subquery,
        ctes: &[CteDef],
        sources: &mut Vec<Source>,
    ) -> Result<Expression> {
        let Subquery {
            this,
            alias,
            column_aliases,
            order_by,
            limit,
            offset,
            distribute_by,
            sort_by,
            cluster_by,
            lateral,
            ..
        } = s;
        if !column_aliases.is_empty()
            || order_by.is_some()
            || limit.is_some()
            || offset.is_some()
            || distribute_by.is_some()
            || sort_by.is_some()
            || cluster_by.is_some()
            || lateral
        {
            return self.decline("subquery in FROM with a column list, LATERAL or options");
        }
        let Some(alias) = alias else {
            return self.decline("subquery in FROM without an alias");
        };
        let Expression::Select(body) = this else {
            return self.decline("subquery in FROM other than SELECT");
        };
        let (body, columns, order) = self.select(self.parts(*body)?, ctes, Mode::Cte, None)?;
        let name = self.key(&alias.name);
        if sources.iter().any(|s| s.key == name) {
            return self.decline("FROM with a table name used twice");
        }
        sources.push(Source {
            key: name.clone(),
            qualifier: name.clone(),
            columns,
            order,
        });
        Ok(Expression::Subquery(Box::new(Subquery {
            this: Expression::Select(Box::new(body)),
            alias: Some(quoted(&name)),
            column_aliases: Vec::new(),
            alias_explicit_as: true,
            alias_keyword: None,
            order_by: None,
            limit: None,
            offset: None,
            distribute_by: None,
            sort_by: None,
            cluster_by: None,
            lateral: false,
            modifiers_inside: false,
            trailing_comments: Vec::new(),
            inferred_type: None,
        })))
    }

    /// A parameter `$n`, written as a typed `?` numbered `n` (see "Parameters"), and its
    /// operand: its source type as the caller gave it (`Options::params`).
    pub(super) fn parameter(&self, p: &Parameter) -> Result<(Expression, Operand)> {
        let Some(n) = dollar_index(p) else {
            return self.decline("parameter other than $n (a named parameter)");
        };
        let i = n as usize - 1;
        let Some(param_type) = self.params.get(i) else {
            return self.decline("parameter without a type");
        };
        let (to, op) = match param_type {
            NType::Text {
                max_units: None,
                fixed: false,
            } => (
                DataType::VarChar {
                    length: None,
                    parenthesized_length: false,
                },
                both(text()),
            ),
            NType::Int {
                bits: 8 | 16 | 32,
                signed: true,
            } => (
                DataType::Int {
                    length: None,
                    integer_spelling: true,
                },
                both(int(32)),
            ),
            NType::Int {
                bits: 64,
                signed: true,
            } => (DataType::BigInt { length: None }, both(int(64))),
            _ => {
                return self.decline(
                    "parameter of a type other than VARCHAR, TINYINT, SMALLINT, INTEGER or \
                     BIGINT",
                )
            }
        };
        // A text parameter may be `''`, `NULL` on an engine that reads it so.
        if let Err(m) = self.pair.empty_text(&op) {
            return self.declined(m);
        }
        self.used[i].set(true);
        let placeholder = Expression::Placeholder(Placeholder { index: Some(n) });
        Ok((cast(placeholder, to), op))
    }

    /// The catalog's entry for a schema or table name (`kind`) the source wrote as `written`
    /// (`quoted` where in quotes), found by `find` and named by `name_of`, as the source reads
    /// the name. A source that matches names ignoring case (DuckDB, SQL Server) finds it as
    /// written, as the catalog does. One that folds an unquoted name (HANA and Oracle to upper
    /// case, PostgreSQL to lower) and matches a quoted one exactly reads the folded name, or
    /// the quoted one as written: it is found as that name, or in another case where the
    /// source's name is its own folded spelling and the catalog's the target's (a table both
    /// created without quotes: HANA's `NUMS`, DuckDB's `nums`). A target that matches every
    /// name ignoring case (DuckDB, SQL Server) holds one table of a name in any case, so the
    /// one it has is found. A name the catalog has only in another case otherwise, or in more
    /// than one case, declines: the source reads a table the target may not have, or another
    /// one.
    pub(super) fn catalog_lookup<T>(
        &self,
        kind: &str,
        written: &str,
        quoted: bool,
        find: impl Fn(&str) -> Option<T>,
        name_of: impl Fn(&T) -> &str,
    ) -> Result<Option<T>> {
        let ids = &self.pair.from.identifiers;
        let upper = match ids.unquoted {
            Fold::Upper => true,
            Fold::Lower => false,
            Fold::Insensitive => return Ok(find(written)),
        };
        if quoted && ids.quoted == Match::Insensitive {
            return Ok(find(written));
        }
        let fold = |n: &str| {
            if upper {
                n.to_ascii_uppercase()
            } else {
                n.to_ascii_lowercase()
            }
        };
        let read = if quoted {
            written.to_string()
        } else {
            fold(written)
        };
        let mut found: Vec<T> = Vec::new();
        for n in [
            read.clone(),
            read.to_ascii_uppercase(),
            read.to_ascii_lowercase(),
        ] {
            if let Some(t) = find(&n) {
                if !found.iter().any(|f| name_of(f) == name_of(&t)) {
                    found.push(t);
                }
            }
        }
        let Some(entry) = found.pop() else {
            return Ok(None);
        };
        if !found.is_empty() {
            return self.decline(format_args!(
                "{kind} name {} has in more than one case",
                self.to_name()
            ));
        }
        // A target that matches every name ignoring case (DuckDB, SQL Server) holds no other
        // table of that name in another case: the one it has is the one its SQL binds.
        if self.pair.to.identifiers.quoted == Match::Insensitive {
            return Ok(Some(entry));
        }
        let name = name_of(&entry);
        let target_spelling = match self.pair.to.identifiers.unquoted {
            Fold::Upper => name == name.to_ascii_uppercase(),
            Fold::Lower => name == name.to_ascii_lowercase(),
            Fold::Insensitive => true,
        };
        let same = name == read
            || (read == fold(&read) && name.eq_ignore_ascii_case(&read) && target_spelling);
        if !same {
            return self.decline(format_args!(
                "{kind} name {} has only in another case",
                self.to_name()
            ));
        }
        Ok(Some(entry))
    }

    /// The schema and name, as the source wrote them, of a table that is not a `WITH` name, if
    /// it is in the target's catalog.
    pub(super) fn catalog_name<'n>(
        &'n self,
        catalog: Option<&'n str>,
        schema: Option<&'n str>,
        name: &'n str,
    ) -> Result<(&'n str, &'n str)> {
        let alias = self.key(self.catalog_alias);
        match (catalog, schema, self.default_schema) {
            (Some(c), Some(s), _) if self.key(c) == alias => Ok((s, name)),
            // `x.t` with `x` the catalog alias would be that catalog's default schema.
            (None, Some(s), Some(_)) if self.key(s) != alias => Ok((s, name)),
            (None, None, Some(default)) => Ok((default, name)),
            _ => self.decline(format_args!("table outside the {} catalog", self.to_name())),
        }
    }
}

/// Whether `op` is a source timestamp that is a target date (`date_trunc`'s midnight).
fn midnight(op: &Operand) -> bool {
    matches!(op, Operand::Typed(t)
        if matches!((&t.src, &t.dst), (NType::Timestamp { .. }, NType::Date)))
}
