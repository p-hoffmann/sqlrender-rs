use super::build::{
    agg, cast, column, count_of, double_type, is_date, is_number, numeric_literal, paren,
    positive_integer, predicate, unary, unit_literal, unparen,
};
use super::params::{case_mapped, has_parameter, upper_constant, upper_parameter};
use super::scope::{parts, Clause, Col, Found, Mode, Scope, Source};
use super::select::{plain_agg, plain_star};
use super::text_guard::{ascii_lower, ascii_order_key, text_to_integer};
use super::types::{
    comparable, computes, exact, extremum, inequality_ok, known, orderable, outputs, sortable,
    unify, Class, Width, CASE_MAPPING, DIVIDE, GROUP_BY_PARAMETER, MULTIPLY, NEGATIVE_ZERO,
    PARAMETER_KEY, TEXT_ORDER, TINYINT,
};
use super::{key, unsupported, Result};
use polyglot_sql::expressions::{
    AggFunc, Between, BinaryOp, Case, Cast, Column, CountFunc, DataType, Exists, GroupBy, In,
    IsNull, LikeOp, Literal, Ordered, TrimFunc, TrimPosition, UnaryOp, VarArgFunc, WindowFunction,
};
use polyglot_sql::traversal::ExpressionWalk;
use polyglot_sql::Expression;

impl Scope<'_, '_> {
    /// A select-list item, appended to `items` with the name DuckDB gives its column (lower
    /// case) and its class, `*` and `t.*` expanded.
    pub(super) fn item(
        &self,
        e: Expression,
        mode: Mode,
        items: &mut Vec<(Expression, Col)>,
    ) -> Result<()> {
        let (name, this) = match e {
            Expression::Star(star) => {
                if !plain_star(&star) {
                    return unsupported("DuckDB * with options");
                }
                let sources: Vec<&Source> = match &star.table {
                    None => self.sources.iter().collect(),
                    Some(t) => match self.source(&t.name) {
                        Some(s) => vec![s],
                        None => return unsupported("DuckDB t.* of a table not in scope"),
                    },
                };
                for s in sources {
                    for c in &s.columns {
                        let col = Col {
                            name: key(&c.name),
                            ..c.clone()
                        };
                        items.push((column(&s.qualifier, c), col));
                    }
                }
                return Ok(());
            }
            Expression::Alias(a) => {
                if !a.column_aliases.is_empty() {
                    return unsupported("DuckDB alias with a column list");
                }
                (Some(key(&a.alias.name)), a.this)
            }
            Expression::Column(c) => (Some(key(&c.name.name)), Expression::Column(c)),
            e => (None, e),
        };
        let typed = match unparen(&this) {
            Expression::Literal(l) => match l.as_ref() {
                Literal::String(_) => Some(text_type()),
                Literal::Number(n) if n.bytes().all(|b| b.is_ascii_digit()) => {
                    Some(DataType::Int {
                        length: None,
                        integer_spelling: false,
                    })
                }
                _ => None,
            },
            _ => None,
        };
        if let Some(to) = typed {
            // An ASCII string literal or an integer literal (within INTEGER, as every integer
            // literal the translation takes), typed (see "Output columns").
            let (e, class) = self.expr(this, Clause::Other)?;
            let name = match (name, mode) {
                (Some(name), _) => name,
                (None, Mode::Cte) => {
                    return unsupported("DuckDB WITH query column without a name (alias it)")
                }
                (None, _) => String::new(),
            };
            items.push((
                cast(e, to),
                Col {
                    name,
                    class,
                    as_double: false,
                },
            ));
            return Ok(());
        }
        if mode == Mode::Top {
            if let Some(inner) = decimal_output(&this) {
                // See "Decimal output columns".
                let (e, class) = self.expr(inner, Clause::Other)?;
                if matches!(class, Class::Double | Class::Int(_)) {
                    items.push((
                        e,
                        Col {
                            name: name.unwrap_or_default(),
                            class: Class::Unknown,
                            as_double: false,
                        },
                    ));
                    return Ok(());
                }
                return unsupported(format!("DuckDB CAST of {class:?} to DECIMAL"));
            }
        }
        if matches!(unparen(&this), Expression::Literal(_) | Expression::Null(_)) {
            // DuckDB's and HANA's types of a bare literal differ (and HANA has no NULL type).
            return unsupported("DuckDB literal or NULL as a select-list item");
        }
        let bare_column = matches!(this, Expression::Column(_));
        let (e, class) = self.expr(this, Clause::Other)?;
        if !outputs(class) || (class == Class::Unknown && !bare_column) {
            return unsupported(format!("DuckDB select-list item of {class:?}"));
        }
        let name = match (name, mode) {
            (Some(name), _) => name,
            (None, Mode::Cte) => {
                return unsupported("DuckDB WITH query column without a name (alias it)")
            }
            (None, _) => String::new(),
        };
        items.push((
            e,
            Col {
                name,
                class,
                as_double: false,
            },
        ));
        Ok(())
    }

    /// `e`, an output column, with the `CAST(… AS DOUBLE)` of a HANA `DECIMAL` column removed
    /// where the output is that column's value unchanged: the column itself, `min` or `max` of
    /// it, and `coalesce` or `CASE` whose every result is that same value or `NULL` (HANA's
    /// result is then of the column's own type). HANA then returns the `DECIMAL`, which trex's
    /// scan converts to `DOUBLE` as it converts the column on the DuckDB path. With `grouped`,
    /// only inside `min` or `max`.
    pub(super) fn bare_decimal(&self, e: &Expression, grouped: bool) -> Option<Expression> {
        crate::stack::grow(|| self.bare_decimal_at(e, grouped))
    }

    pub(super) fn bare_decimal_at(&self, e: &Expression, grouped: bool) -> Option<Expression> {
        use Expression as E;
        match e {
            E::Cast(c) if !grouped && matches!(c.to, DataType::Double { .. }) => match &c.this {
                E::Column(col) if self.decimal_column(col) => Some(c.this.clone()),
                _ => None,
            },
            E::Paren(p) => self.bare_decimal(&p.this, grouped).map(paren),
            E::Min(a) => Some(E::Min(Box::new(agg(self.bare_decimal(&a.this, false)?)))),
            E::Max(a) => Some(E::Max(Box::new(agg(self.bare_decimal(&a.this, false)?)))),
            // A window's min or max: its argument as for min and max; not in a grouped query,
            // where the argument must be written as GROUP BY writes it.
            E::WindowFunction(w) if !grouped => {
                let this = match &w.this {
                    E::Min(a) => E::Min(Box::new(agg(self.bare_decimal(&a.this, false)?))),
                    E::Max(a) => E::Max(Box::new(agg(self.bare_decimal(&a.this, false)?))),
                    _ => return None,
                };
                Some(E::WindowFunction(Box::new(WindowFunction {
                    this,
                    ..(**w).clone()
                })))
            }
            E::Coalesce(f) => Some(E::Coalesce(Box::new(VarArgFunc {
                expressions: self.same_bare(f.expressions.iter(), grouped)?,
                original_name: None,
                inferred_type: None,
            }))),
            E::Case(c) => {
                let results = c.whens.iter().map(|(_, then)| then).chain(c.else_.as_ref());
                let mut bare = self.same_bare(results, grouped)?.into_iter();
                let mut out = (**c).clone();
                for (_, then) in &mut out.whens {
                    *then = bare.next()?;
                }
                if let Some(else_) = &mut out.else_ {
                    *else_ = bare.next()?;
                }
                Some(E::Case(Box::new(out)))
            }
            _ => None,
        }
    }

    /// `results` through [`Self::bare_decimal`], if each is `NULL` or one and the same bare
    /// value (at least once). Two different DECIMAL columns may be of different precision and
    /// scale, which HANA's result type may not hold.
    pub(super) fn same_bare<'e>(
        &self,
        results: impl Iterator<Item = &'e Expression>,
        grouped: bool,
    ) -> Option<Vec<Expression>> {
        let mut value: Option<Expression> = None;
        let mut out = Vec::new();
        for r in results {
            if matches!(r, Expression::Null(_)) {
                out.push(r.clone());
                continue;
            }
            let bare = self.bare_decimal(r, grouped)?;
            match &value {
                None => value = Some(bare.clone()),
                Some(v) if *v == bare => {}
                Some(_) => return None,
            }
            out.push(bare);
        }
        value.map(|_| out)
    }

    /// Whether `c` is a HANA `DECIMAL` column (written `CAST(… AS DOUBLE)`, see [`class_of`](super::types::class_of))
    /// of this scope's tables or of those around it.
    pub(super) fn decimal_column(&self, c: &Column) -> bool {
        crate::stack::grow(|| {
            let Some(t) = &c.table else {
                return false;
            };
            match self.sources.iter().find(|s| s.qualifier == t.name) {
                Some(s) => s
                    .columns
                    .iter()
                    .any(|col| col.as_double && col.name == c.name.name),
                None => self.outer.is_some_and(|o| o.decimal_column(c)),
            }
        })
    }

    pub(super) fn source(&self, qualifier: &str) -> Option<&Source> {
        let k = key(qualifier);
        self.sources.iter().find(|s| s.key == k)
    }

    /// The column `name` of `table` (or of any table), in this scope or the ones around it.
    pub(super) fn find(&self, table: Option<&str>, name: &str) -> Result<Option<Found>> {
        crate::stack::grow(|| self.find_at(table, name))
    }

    pub(super) fn find_at(&self, table: Option<&str>, name: &str) -> Result<Option<Found>> {
        let in_source = |s: &Source| -> Result<Option<Found>> {
            let mut found = s.columns.iter().filter(|col| key(&col.name) == name);
            match (found.next(), found.next()) {
                (Some(col), None) => Ok(Some((
                    column(&s.qualifier, col),
                    col.class,
                    s.qualifier.clone(),
                ))),
                (None, _) => Ok(None),
                (Some(_), Some(_)) => unsupported("DuckDB column name ambiguous by case on HANA"),
            }
        };
        let hit = match table {
            Some(t) => match self.source(t) {
                Some(s) => match in_source(s)? {
                    Some(hit) => Some(hit),
                    None => return unsupported("DuckDB column unknown to HANA"),
                },
                None => None,
            },
            None => {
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
        if hit.is_some() {
            return Ok(hit);
        }
        let Some(outer) = self.outer else {
            return Ok(None);
        };
        let hit = outer.find(table, name)?;
        if let Some((_, _, qualifier)) = &hit {
            // HANA would resolve the qualifier to this query's table of that name.
            if self.sources.iter().any(|s| &s.qualifier == qualifier) {
                return unsupported("DuckDB outer column whose table name a subquery reuses");
            }
        }
        Ok(hit)
    }

    pub(super) fn column(&self, c: Column, clause: Clause) -> Result<(Expression, Class)> {
        if c.join_mark {
            return unsupported("DuckDB (+) join marker");
        }
        let k = key(&c.name.name);
        if c.table.is_none() && clause != Clause::Other && self.aliases.contains(&k) {
            // A bare alias of `ORDER BY` or `GROUP BY` is read by `alias_item`. Here the name
            // is in an expression of `ORDER BY` or `GROUP BY`, or a bare `GROUP BY` name that is
            // a column too, where DuckDB reads a column of the query's own tables first. Which
            // `HAVING` reads on HANA is not verified.
            if clause == Clause::Having {
                return unsupported("DuckDB HAVING name of a select-list alias");
            }
            if !self.own_column(&k) {
                return unsupported(
                    "DuckDB GROUP BY or ORDER BY expression with a select-list alias",
                );
            }
        }
        match self.find(c.table.as_ref().map(|t| t.name.as_str()), &k)? {
            Some((e, class, _)) => Ok((e, class)),
            None => unsupported("DuckDB column unknown to HANA"),
        }
    }

    /// A condition (`WHERE`, `ON`, an operand of `AND`, `OR`, `NOT`).
    pub(super) fn condition(&self, e: Expression) -> Result<Expression> {
        self.condition_in(e, Clause::Other)
    }

    pub(super) fn condition_in(&self, e: Expression, clause: Clause) -> Result<Expression> {
        match self.expr(e, clause)? {
            (e, Class::Predicate) => Ok(e),
            _ => unsupported("DuckDB condition that is not a predicate"),
        }
    }

    /// Whether a table of this query (not one around it) has a column `name` ([`key`]).
    pub(super) fn own_column(&self, name: &str) -> bool {
        self.sources
            .iter()
            .any(|s| s.columns.iter().any(|c| key(&c.name) == name))
    }

    /// The select item `e` names, where DuckDB reads `e` as it (see "Select-list aliases"): `e`
    /// a bare unqualified name that is a select-list alias, in `ORDER BY`, or in `GROUP BY`
    /// where no table of the query has a column of that name (DuckDB reads the column first).
    /// None where `e` is read as an expression.
    pub(super) fn alias_item(&self, e: &Expression, clause: Clause) -> Result<Option<Expression>> {
        // DuckDB reads `(a)` as `a`.
        let Expression::Column(c) = unparen(e) else {
            return Ok(None);
        };
        let k = key(&c.name.name);
        if c.table.is_some() || c.join_mark || !self.aliases.contains(&k) {
            return Ok(None);
        }
        match clause {
            Clause::OrderBy => {}
            Clause::GroupBy if !self.own_column(&k) => {}
            _ => return Ok(None),
        }
        let mut named = self.items.iter().filter(|(name, _)| *name == k);
        let item = match (named.next(), named.next()) {
            (Some((_, item)), None) => item,
            _ => return unsupported("DuckDB select-list alias used for more than one item"),
        };
        let window = |e: &Expression| matches!(e, Expression::WindowFunction(_));
        let aggregate = |e: &Expression| {
            matches!(
                e,
                Expression::Count(_)
                    | Expression::Sum(_)
                    | Expression::Avg(_)
                    | Expression::Min(_)
                    | Expression::Max(_)
                    | Expression::WindowFunction(_)
                    | Expression::Select(_)
                    | Expression::Subquery(_)
            )
        };
        if item.contains(window) || (clause == Clause::GroupBy && item.contains(aggregate)) {
            return unsupported(
                "DuckDB GROUP BY or ORDER BY alias of an aggregate or window function",
            );
        }
        Ok(Some(item.clone()))
    }

    /// The expressions of a `GROUP BY`, as written for HANA, and whether all are [`exact`].
    pub(super) fn group_by(&self, g: GroupBy) -> Result<(Vec<Expression>, bool)> {
        if g.all.is_some() || g.totals {
            return unsupported("DuckDB GROUP BY ALL");
        }
        let mut exprs = Vec::with_capacity(g.expressions.len());
        let mut all_exact = true;
        for e in g.expressions {
            if matches!(unparen(&e), Expression::Literal(_)) {
                return unsupported("DuckDB GROUP BY position");
            }
            if matches!(
                unparen(&e),
                Expression::Parameter(_) | Expression::Placeholder(_)
            ) {
                return unsupported(PARAMETER_KEY);
            }
            let (item, clause) = match self.alias_item(&e, Clause::GroupBy)? {
                Some(item) => (item, Clause::Other),
                None => (e, Clause::GroupBy),
            };
            if has_parameter(&item) {
                return unsupported(GROUP_BY_PARAMETER);
            }
            let (e, class) = self.expr(item, clause)?;
            if !orderable(class) {
                return unsupported(format!("DuckDB GROUP BY {class:?}"));
            }
            all_exact &= exact(class);
            exprs.push(e);
        }
        Ok((exprs, all_exact))
    }

    /// Whether `by` (expressions as written for HANA) holds every `GROUP BY` expression of this
    /// `SELECT`: no two of its rows are then equal in `by`, so an order by `by` is total. Not
    /// when a key is a `DOUBLE` or `REAL` ([`exact`]): a group of -0.0 and 0.0 may show either.
    pub(super) fn total(&self, by: &[&Expression]) -> bool {
        self.keys
            .is_some_and(|keys| keys.iter().all(|k| by.contains(&k)))
    }

    /// An `ORDER BY` item, with DuckDB's `NULL` order written out.
    pub(super) fn ordered(&self, ord: Ordered, clause: Clause) -> Result<Ordered> {
        if ord.with_fill.is_some() || ord.nulls_auto {
            return unsupported("DuckDB ORDER BY option");
        }
        if matches!(unparen(&ord.this), Expression::Literal(_)) {
            return unsupported("DuckDB ORDER BY position");
        }
        if matches!(
            unparen(&ord.this),
            Expression::Parameter(_) | Expression::Placeholder(_)
        ) {
            return unsupported(PARAMETER_KEY);
        }
        let (this, class) = self.expr(ord.this, clause)?;
        // Text orders alike when it is printable ASCII (see "Text order").
        let this = if class == Class::Text {
            ascii_order_key(this)
        } else if !sortable(class) {
            return unsupported(format!("DuckDB ORDER BY {class:?}"));
        } else {
            this
        };
        let mut item = if ord.desc {
            Ordered::desc(this)
        } else {
            Ordered::asc(this)
        };
        // DuckDB's default: NULLs last in both directions.
        item.nulls_first = Some(ord.nulls_first.unwrap_or(false));
        Ok(item)
    }

    /// Two operands that compare alike.
    pub(super) fn pair(
        &self,
        left: Expression,
        right: Expression,
        clause: Clause,
    ) -> Result<BinaryOp> {
        Ok(self.pair_classes(left, right, clause)?.0)
    }

    /// [`Self::pair`], and the operands' classes.
    pub(super) fn pair_classes(
        &self,
        left: Expression,
        right: Expression,
        clause: Clause,
    ) -> Result<(BinaryOp, Class, Class)> {
        let (left, l) = self.expr(left, clause)?;
        let (right, r) = self.expr(right, clause)?;
        if !comparable(l, r) {
            return unsupported(format!(
                "DuckDB comparison of {l:?} and {r:?} (DuckDB and HANA convert differently)"
            ));
        }
        Ok((BinaryOp::new(left, right), l, r))
    }

    /// `=` or `<>`; with `upper` on a side, see "Case mapping".
    pub(super) fn comparison(&self, op: BinaryOp, clause: Clause) -> Result<Box<BinaryOp>> {
        if case_mapped(&op.left) || case_mapped(&op.right) {
            // `upper` against a constant, or `upper($n)` against `upper` of other text.
            let constant = upper_constant(&op.left) || upper_constant(&op.right);
            let parameter =
                |a: &Expression, b: &Expression| upper_parameter(a).is_some() && case_mapped(b);
            if !constant && !parameter(&op.left, &op.right) && !parameter(&op.right, &op.left) {
                return unsupported(CASE_MAPPING);
            }
            return Ok(Box::new(BinaryOp::new(
                self.case_operand(op.left, clause)?,
                self.case_operand(op.right, clause)?,
            )));
        }
        Ok(Box::new(self.pair(op.left, op.right, clause)?))
    }

    /// An operand of a comparison of text with `upper` on a side (see "Case mapping"):
    /// `upper(s)` of text `s`, or text (`lower` is declined where [`Self::expr`] reads it).
    /// This is the only place `upper` is translated: with it, every text parameter of the
    /// statement must have an ASCII value (DuckDB and HANA map the case of non-ASCII text
    /// differently: `upper('ﬁ')`, `upper('ſ')`, `upper('ı')`, …), wherever the parameter is.
    pub(super) fn case_operand(&self, e: Expression, clause: Clause) -> Result<Expression> {
        match e {
            Expression::Paren(p) => Ok(paren(self.case_operand(p.this, clause)?)),
            Expression::Upper(f) => {
                self.tr.upper.set(true);
                Ok(Expression::Upper(unary(
                    self.text(f.this, clause, "upper")?,
                )))
            }
            e => self.text(e, clause, "comparison with upper"),
        }
    }

    /// `<`, `<=`, `>` or `>=`: also ordered alike ([`inequality_ok`]).
    pub(super) fn inequality(&self, op: BinaryOp, clause: Clause) -> Result<Box<BinaryOp>> {
        let (op, l, r) = self.pair_classes(op.left, op.right, clause)?;
        if !inequality_ok(&op.left, l, &op.right, r) {
            return unsupported(TEXT_ORDER);
        }
        Ok(Box::new(op))
    }

    pub(super) fn logical(&self, op: BinaryOp, clause: Clause) -> Result<Box<BinaryOp>> {
        Ok(Box::new(BinaryOp::new(
            self.condition_in(op.left, clause)?,
            self.condition_in(op.right, clause)?,
        )))
    }

    /// An operand of `+`, `-`, `*`, `/`, `||` and of calls: not `NULL` or a predicate.
    pub(super) fn operand(&self, e: Expression, clause: Clause) -> Result<(Expression, Class)> {
        let (e, class) = self.expr(e, clause)?;
        if !known(class) || class == Class::Null {
            return unsupported(format!("DuckDB operand of {class:?}"));
        }
        Ok((e, class))
    }

    /// `+`, `-` or `*`.
    pub(super) fn arithmetic(
        &self,
        op: BinaryOp,
        clause: Clause,
    ) -> Result<(Box<BinaryOp>, Class)> {
        let (left, l) = self.operand(op.left, clause)?;
        let (right, r) = self.operand(op.right, clause)?;
        if [l, r].contains(&Class::Int(Width::Tiny)) {
            return unsupported(TINYINT);
        }
        let class = match (l, r) {
            (Class::Int(a), Class::Int(b)) if a == b || (computes(a) && computes(b)) => {
                Class::Int(a.max(b))
            }
            (Class::Double, Class::Double)
            | (Class::Double, Class::Int(Width::Narrow))
            | (Class::Int(Width::Narrow), Class::Double) => Class::Double,
            _ => return unsupported(format!("DuckDB arithmetic on {l:?} and {r:?}")),
        };
        Ok((Box::new(BinaryOp::new(left, right)), class))
    }

    /// The single operand of a call, which must be of a class `ok` accepts.
    pub(super) fn arg(
        &self,
        e: Expression,
        clause: Clause,
        what: &str,
        ok: impl Fn(Class) -> bool,
    ) -> Result<(Expression, Class)> {
        let (e, class) = self.operand(e, clause)?;
        if !ok(class) {
            return unsupported(format!("DuckDB {what} of {class:?}"));
        }
        Ok((e, class))
    }

    pub(super) fn text(&self, e: Expression, clause: Clause, what: &str) -> Result<Expression> {
        Ok(self.arg(e, clause, what, |c| c == Class::Text)?.0)
    }

    pub(super) fn date(&self, e: Expression, clause: Clause, what: &str) -> Result<Expression> {
        Ok(self
            .arg(e, clause, what, |c| {
                matches!(c, Class::Date | Class::Midnight)
            })?
            .0)
    }

    /// A subquery (`IN`, `EXISTS`), seeing this scope's tables.
    pub(super) fn subquery(&self, e: Expression, mode: Mode) -> Result<(Expression, Vec<Col>)> {
        let Expression::Select(s) = e else {
            return unsupported(format!("DuckDB {} as a subquery", e.variant_name()));
        };
        // The order of rows in IN or EXISTS is not read: an inner order is not needed.
        let (s, cols, _) = self.tr.select(parts(*s)?, self.ctes, mode, Some(self))?;
        Ok((Expression::Select(Box::new(s)), cols))
    }

    /// An expression as written for HANA, and its class. One level of the translation's
    /// recursion: on a new stack segment if little is left (see `stack.rs`), so the deepest
    /// statement polyglot's guard accepts translates on any thread.
    pub(super) fn expr(&self, e: Expression, clause: Clause) -> Result<(Expression, Class)> {
        crate::stack::grow(|| self.expr_at(e, clause))
    }

    pub(super) fn expr_at(&self, e: Expression, clause: Clause) -> Result<(Expression, Class)> {
        use Expression as E;
        match e {
            E::Column(c) => self.column(*c, clause),
            E::Literal(l) => match *l {
                // HANA reads a quoted literal as VARCHAR: ASCII only.
                Literal::String(s) if s.is_ascii() => {
                    Ok((E::Literal(Box::new(Literal::String(s))), Class::Text))
                }
                Literal::Number(n) if is_number(&n) => {
                    let class = if n.contains('.') {
                        Class::Decimal
                    } else {
                        Class::Int(Width::Narrow)
                    };
                    Ok((E::Literal(Box::new(Literal::Number(n))), class))
                }
                Literal::Date(d) if is_date(&d) => {
                    Ok((E::Literal(Box::new(Literal::Date(d))), Class::Date))
                }
                _ => unsupported("DuckDB literal outside INTEGER, 18 decimal digits or a DATE"),
            },
            E::Null(n) => Ok((E::Null(n), Class::Null)),
            E::Paren(p) => {
                let (this, class) = self.expr(p.this, clause)?;
                Ok((paren(this), class))
            }
            E::Eq(op) => predicate(E::Eq(self.comparison(*op, clause)?)),
            E::Neq(op) => predicate(E::Neq(self.comparison(*op, clause)?)),
            E::Lt(op) => predicate(E::Lt(self.inequality(*op, clause)?)),
            E::Lte(op) => predicate(E::Lte(self.inequality(*op, clause)?)),
            E::Gt(op) => predicate(E::Gt(self.inequality(*op, clause)?)),
            E::Gte(op) => predicate(E::Gte(self.inequality(*op, clause)?)),
            E::And(op) => predicate(E::And(self.logical(*op, clause)?)),
            E::Or(op) => predicate(E::Or(self.logical(*op, clause)?)),
            E::Not(op) => predicate(E::Not(Box::new(UnaryOp {
                this: self.condition_in(op.this, clause)?,
                inferred_type: None,
            }))),
            E::IsNull(n) => {
                let (this, class) = self.expr(n.this, clause)?;
                if class == Class::Predicate {
                    return unsupported("DuckDB IS NULL of a predicate");
                }
                predicate(E::IsNull(Box::new(IsNull {
                    this,
                    not: n.not,
                    postfix_form: false,
                })))
            }
            E::Between(b) => {
                if b.symmetric.is_some() {
                    return unsupported("DuckDB BETWEEN SYMMETRIC");
                }
                let (this, class) = self.expr(b.this, clause)?;
                let (low, l) = self.expr(b.low, clause)?;
                let (high, h) = self.expr(b.high, clause)?;
                if !comparable(class, l) || !comparable(class, h) {
                    return unsupported(format!("DuckDB BETWEEN of {class:?}, {l:?} and {h:?}"));
                }
                if !inequality_ok(&this, class, &low, l) || !inequality_ok(&this, class, &high, h) {
                    return unsupported(TEXT_ORDER);
                }
                predicate(E::Between(Box::new(Between {
                    this,
                    low,
                    high,
                    not: b.not,
                    symmetric: None,
                })))
            }
            E::In(i) => {
                let i = *i;
                if i.global || i.unnest.is_some() || i.is_field {
                    return unsupported("DuckDB IN option");
                }
                if case_mapped(&i.this) {
                    // `upper(s) [NOT] IN (…)` of constants (see "Case mapping").
                    let constant =
                        |e: &Expression| upper_constant(e) || upper_parameter(e).is_some();
                    if i.query.is_some()
                        || i.expressions.is_empty()
                        || !i.expressions.iter().all(constant)
                    {
                        return unsupported(CASE_MAPPING);
                    }
                    let this = self.case_operand(i.this, clause)?;
                    let expressions = i
                        .expressions
                        .into_iter()
                        .map(|e| self.case_operand(e, clause))
                        .collect::<Result<Vec<_>>>()?;
                    return predicate(E::In(Box::new(In {
                        this,
                        expressions,
                        query: None,
                        not: i.not,
                        global: false,
                        unnest: None,
                        is_field: false,
                    })));
                }
                let (this, class) = self.expr(i.this, clause)?;
                let mut expressions = Vec::with_capacity(i.expressions.len());
                for e in i.expressions {
                    let (e, c) = self.expr(e, clause)?;
                    if !comparable(class, c) {
                        return unsupported(format!("DuckDB IN of {class:?} and {c:?}"));
                    }
                    expressions.push(e);
                }
                let query = match i.query {
                    None => None,
                    Some(q) => {
                        let (q, cols) = self.subquery(q, Mode::In)?;
                        if !comparable(class, cols[0].class) {
                            return unsupported(format!(
                                "DuckDB IN of {class:?} and {:?}",
                                cols[0].class
                            ));
                        }
                        Some(q)
                    }
                };
                if query.is_some() != expressions.is_empty() {
                    return unsupported("DuckDB IN of a list and a query");
                }
                predicate(E::In(Box::new(In {
                    this,
                    expressions,
                    query,
                    not: i.not,
                    global: false,
                    unnest: None,
                    is_field: false,
                })))
            }
            E::Exists(x) => {
                let (this, _) = self.subquery(x.this, Mode::Exists)?;
                predicate(E::Exists(Box::new(Exists { this, not: x.not })))
            }
            E::Like(l) => predicate(E::Like(self.like(*l, clause)?)),
            E::Add(op) => {
                let (op, class) = self.arithmetic(*op, clause)?;
                Ok((E::Add(op), class))
            }
            E::Sub(op) => {
                let (op, class) = self.arithmetic(*op, clause)?;
                Ok((E::Sub(op), class))
            }
            E::Mul(op) => {
                let (op, class) = self.arithmetic(*op, clause)?;
                if class == Class::Double
                    && !positive_integer(&op.left)
                    && !positive_integer(&op.right)
                {
                    return unsupported(MULTIPLY);
                }
                Ok((E::Mul(op), class))
            }
            E::Div(op) => {
                let numeric = |c| matches!(c, Class::Int(_) | Class::Double);
                if positive_integer(&op.right) {
                    // An integer by a positive integer literal.
                    if let Ok((left, Class::Int(_))) =
                        self.arg(op.left.clone(), clause, "/", numeric)
                    {
                        let (right, _) = self.arg(op.right, clause, "/", numeric)?;
                        return Ok((E::Div(Box::new(BinaryOp::new(left, right))), Class::Double));
                    }
                }
                // A literal divisor other than a positive integer: no row divides alike.
                if numeric_literal(&op.right)
                    || matches!(unparen(&op.right), E::Neg(n) if numeric_literal(&n.this))
                {
                    return unsupported(DIVIDE);
                }
                // See "Division".
                match self.guarded_division(op.left, op.right, clause)? {
                    Some(quotient) => Ok(quotient),
                    None => unsupported(DIVIDE),
                }
            }
            E::Neg(op) => {
                let (this, class) = self.operand(op.this, clause)?;
                if class == Class::Int(Width::Tiny) {
                    return unsupported(TINYINT);
                }
                // A numeric literal is a DuckDB integer or `DECIMAL`: never -0.0.
                let literal = numeric_literal(&this);
                if matches!(class, Class::Double | Class::Decimal) && !literal {
                    return unsupported(NEGATIVE_ZERO);
                }
                if !matches!(class, Class::Int(_)) && !literal {
                    return unsupported(format!("DuckDB unary - of {class:?}"));
                }
                Ok((
                    E::Neg(Box::new(UnaryOp {
                        this,
                        inferred_type: None,
                    })),
                    class,
                ))
            }
            E::Case(c) => self.case(*c, clause),
            E::Coalesce(f) => {
                let mut args = Vec::with_capacity(f.expressions.len());
                let mut classes = Vec::with_capacity(f.expressions.len());
                for e in f.expressions {
                    let (e, c) = self.expr(e, clause)?;
                    args.push(e);
                    classes.push(c);
                }
                let Some(class) = unify(&classes) else {
                    return unsupported(format!("DuckDB coalesce of {classes:?}"));
                };
                Ok((
                    E::Coalesce(Box::new(VarArgFunc {
                        expressions: args,
                        original_name: None,
                        inferred_type: None,
                    })),
                    class,
                ))
            }
            E::Cast(c) => self.cast(*c, clause),
            E::Count(c) => self.count(*c, clause),
            E::Sum(a) => {
                let (this, _) = self.aggregate(
                    *a,
                    clause,
                    "sum",
                    |c| matches!(c, Class::Int(w) if computes(w)),
                )?;
                // DuckDB sums integers into a HUGEINT; HANA fails past BIGINT.
                let sum = E::Sum(Box::new(agg(this)));
                Ok((
                    cast(sum, DataType::BigInt { length: None }),
                    Class::Int(Width::Wide),
                ))
            }
            E::Avg(a) => {
                let (this, _) =
                    self.aggregate(*a, clause, "avg", |c| c == Class::Int(Width::Narrow))?;
                // DuckDB: the integer sum as a DOUBLE over the count as a DOUBLE.
                let sum = cast(E::Sum(Box::new(agg(this.clone()))), double_type());
                let count = cast(count_of(this), double_type());
                Ok((
                    paren(E::Div(Box::new(BinaryOp::new(sum, count)))),
                    Class::Double,
                ))
            }
            E::Min(a) => {
                let (this, class) = self.aggregate(*a, clause, "min", extremum)?;
                Ok((E::Min(Box::new(agg(this))), class))
            }
            E::Max(a) => {
                let (this, class) = self.aggregate(*a, clause, "max", extremum)?;
                Ok((E::Max(Box::new(agg(this))), class))
            }
            E::WindowFunction(w) => self.window(*w, clause),
            E::Trim(t) => {
                if t.characters.is_some()
                    || t.position != TrimPosition::Both
                    || t.position_explicit
                    || t.sql_standard_syntax
                {
                    return unsupported("DuckDB trim with characters or a side");
                }
                let this = self.text(t.this, clause, "trim")?;
                Ok((
                    E::Trim(Box::new(TrimFunc {
                        this,
                        characters: None,
                        position: TrimPosition::Both,
                        sql_standard_syntax: false,
                        position_explicit: false,
                        inferred_type: None,
                    })),
                    Class::Text,
                ))
            }
            E::Year(f) => Ok((
                E::Year(unary(self.date(f.this, clause, "year")?)),
                Class::Int(Width::Wide),
            )),
            E::Month(f) => Ok((
                E::Month(unary(self.date(f.this, clause, "month")?)),
                Class::Int(Width::Wide),
            )),
            E::Day(f) => Ok((
                E::Day(unary(self.date(f.this, clause, "day")?)),
                Class::Int(Width::Wide),
            )),
            E::Function(f) => self.function(*f, clause),
            E::Lower(f) => {
                // Printable ASCII text only (see "Case mapping").
                let s = self.text(f.this, clause, "lower")?;
                Ok((ascii_lower(s), Class::Text))
            }
            E::Upper(_) => unsupported(CASE_MAPPING),
            E::Parameter(p) => self.tr.parameter(&p),
            E::Placeholder(_) => unsupported(
                "DuckDB ? parameter (DuckDB numbers it by its place in the text; use $n)",
            ),
            other => unsupported(format!(
                "DuckDB {} expression (no verified HANA mapping)",
                other.variant_name()
            )),
        }
    }

    pub(super) fn like(&self, l: LikeOp, clause: Clause) -> Result<Box<LikeOp>> {
        if l.escape.is_some() || l.quantifier.is_some() {
            return unsupported("DuckDB LIKE with ESCAPE or a quantifier");
        }
        // `_` is one character: a code point on DuckDB, possibly a UTF-16 unit on HANA. Whether
        // either engine reads `\` as an escape without `ESCAPE` is not verified.
        let pattern_ok = matches!(&l.right, Expression::Literal(p)
            if matches!(p.as_ref(), Literal::String(s) if !s.contains(['_', '\\'])));
        if !pattern_ok {
            return unsupported("DuckDB LIKE pattern other than a literal without _ or \\");
        }
        Ok(Box::new(LikeOp {
            left: self.text(l.left, clause, "LIKE")?,
            right: self.text(l.right, clause, "LIKE pattern")?,
            escape: None,
            quantifier: None,
            inferred_type: None,
        }))
    }

    pub(super) fn case(&self, c: Case, clause: Clause) -> Result<(Expression, Class)> {
        crate::stack::grow(|| self.case_at(c, clause))
    }

    pub(super) fn case_at(&self, c: Case, clause: Clause) -> Result<(Expression, Class)> {
        let operand = match c.operand {
            None => None,
            Some(o) => Some(self.expr(o, clause)?),
        };
        let mut whens = Vec::with_capacity(c.whens.len());
        let mut classes = Vec::with_capacity(c.whens.len() + 1);
        for (when, then) in c.whens {
            let when = match &operand {
                None => self.condition_in(when, clause)?,
                Some((_, class)) => {
                    let (when, w) = self.expr(when, clause)?;
                    if !comparable(*class, w) {
                        return unsupported(format!("DuckDB CASE of {class:?} WHEN {w:?}"));
                    }
                    when
                }
            };
            let (then, t) = self.expr(then, clause)?;
            classes.push(t);
            whens.push((when, then));
        }
        let else_ = match c.else_ {
            None => None,
            Some(e) => {
                let (e, class) = self.expr(e, clause)?;
                classes.push(class);
                Some(e)
            }
        };
        let Some(class) = unify(&classes) else {
            return unsupported(format!("DuckDB CASE results of {classes:?}"));
        };
        Ok((
            Expression::Case(Box::new(Case {
                operand: operand.map(|(e, _)| e),
                whens,
                else_,
                comments: Vec::new(),
                inferred_type: None,
            })),
            class,
        ))
    }

    pub(super) fn cast(&self, c: Cast, clause: Clause) -> Result<(Expression, Class)> {
        if c.format.is_some() || c.default.is_some() {
            return unsupported("DuckDB CAST with a format or default");
        }
        // A `'yyyy-mm-dd'` literal as a DATE reads alike on both.
        if c.to == DataType::Date {
            if let Expression::Literal(l) = &c.this {
                if matches!(l.as_ref(), Literal::String(s) if is_date(s)) {
                    return Ok((cast(c.this, DataType::Date), Class::Date));
                }
            }
        }
        let (this, from) = self.operand(c.this, clause)?;
        use Class::{
            Date, DateText, Double, Int, Midnight, Real, SecondDateText, Text, TimeText,
            TimestampText,
        };
        let to_text = matches!(
            c.to,
            DataType::VarChar { .. } | DataType::Text | DataType::String { .. }
        );
        if to_text
            && matches!(
                from,
                Text | DateText | TimeText | SecondDateText | TimestampText
            )
        {
            // Already VARCHAR on DuckDB (HANA temporals as ISO text): no cast, and the class
            // stays, as HANA still holds the column's own type.
            return Ok((this, from));
        }
        if from == Text {
            // Exact for canonical integer text, a HANA error otherwise (see "Text to integer").
            let width = match c.to {
                DataType::BigInt { .. } => Width::Wide,
                _ => Width::Narrow,
            };
            if let Some(e) = text_to_integer(this.clone(), c.to.clone()) {
                return Ok((e, Int(width)));
            }
        }
        let to = match (&c.to, from) {
            // An integer's or a DATE's text is short: NVARCHAR(5000) holds it.
            (
                DataType::VarChar { .. } | DataType::Text | DataType::String { .. },
                Int(_) | Date,
            ) => Text,
            (DataType::SmallInt { .. } | DataType::Int { .. }, Int(_)) => Int(Width::Narrow),
            (DataType::BigInt { .. }, Int(_)) => Int(Width::Wide),
            (DataType::Double { .. }, Int(_) | Double | Real) => Double,
            (DataType::Date, Date | Midnight | DateText | SecondDateText | TimestampText) => Date,
            _ => {
                return unsupported(format!(
                    "DuckDB CAST of {from:?} to {:?} (conversions differ)",
                    c.to
                ))
            }
        };
        Ok((cast(this, c.to), to))
    }

    pub(super) fn count(&self, c: CountFunc, clause: Clause) -> Result<(Expression, Class)> {
        if c.filter.is_some() || c.ignore_nulls.is_some() {
            return unsupported("DuckDB count with FILTER or IGNORE NULLS");
        }
        let this = match (c.star, c.this) {
            (true, None) if !c.distinct => None,
            (false, Some(this)) => {
                let (this, class) = self.expr(this, clause)?;
                if class == Class::Predicate || (c.distinct && !orderable(class)) {
                    return unsupported(format!("DuckDB count of {class:?}"));
                }
                Some(this)
            }
            _ => return unsupported("DuckDB count form"),
        };
        Ok((
            Expression::Count(Box::new(CountFunc {
                this,
                star: c.star,
                distinct: c.distinct,
                filter: None,
                ignore_nulls: None,
                original_name: None,
                inferred_type: None,
            })),
            Class::Int(Width::Wide),
        ))
    }

    /// The argument of `sum`, `avg`, `min` or `max`, which must be of a class `ok` accepts.
    pub(super) fn aggregate(
        &self,
        a: AggFunc,
        clause: Clause,
        what: &str,
        ok: impl Fn(Class) -> bool,
    ) -> Result<(Expression, Class)> {
        if !plain_agg(&a) {
            return unsupported(format!("DuckDB {what} with DISTINCT, FILTER or ORDER BY"));
        }
        self.arg(a.this, clause, what, ok)
    }

    /// A call polyglot reads as a plain function: `replace`, `date_trunc`, `date_diff`.
    pub(super) fn function(
        &self,
        f: polyglot_sql::expressions::Function,
        clause: Clause,
    ) -> Result<(Expression, Class)> {
        let name = key(&f.name);
        if f.quoted || !f.qualified_name.is_empty() || f.distinct || f.no_parens {
            return unsupported(format!("DuckDB function {name}"));
        }
        let count = f.args.len();
        if name == "regexp_matches" && matches!(count, 2 | 3) {
            return self.regexp_matches(f.args, clause);
        }
        if name == "concat" && count >= 1 {
            return self.concat(f.args, clause);
        }
        let mut args = f.args.into_iter();
        let mut next = || args.next().expect("argument count checked");
        let (args, class) = match (name.as_str(), count) {
            ("date_trunc" | "datetrunc", 2) => {
                let unit = unit_literal(next())?;
                let d = self.date(next(), clause, "date_trunc")?;
                (vec![unit, d], Class::Midnight)
            }
            ("date_diff" | "datediff", 3) => {
                let unit = unit_literal(next())?;
                let a = self.date(next(), clause, "date_diff")?;
                let b = self.date(next(), clause, "date_diff")?;
                (vec![unit, a, b], Class::Int(Width::Wide))
            }
            _ => return unsupported(format!("DuckDB function {name} (no verified HANA mapping)")),
        };
        Ok((
            Expression::Function(Box::new(polyglot_sql::expressions::Function::new(
                name, args,
            ))),
            class,
        ))
    }
}

fn text_type() -> DataType {
    DataType::VarChar {
        length: None,
        parenthesized_length: false,
    }
}

/// DuckDB's scale of `DECIMAL`, `DECIMAL(p)` or `DECIMAL(p, s)` (`NUMERIC` alike).
fn decimal_scale(to: &DataType) -> Option<u32> {
    match to {
        DataType::Decimal {
            precision: None,
            scale: None,
        } => Some(3),
        DataType::Decimal {
            precision: Some(_),
            scale,
        } => Some(scale.unwrap_or(0)),
        _ => None,
    }
}

/// `x` of an output column `CAST(x AS DECIMAL…)`, or `round(CAST(x AS DECIMAL(p, s)), k)` with
/// an integer literal `k` of at least `s` (which leaves the value and type as they are); None
/// for anything else.
fn decimal_output(e: &Expression) -> Option<Expression> {
    let (c, digits) = match unparen(e) {
        Expression::Cast(c) => (c, None),
        Expression::Function(f)
            if key(&f.name) == "round"
                && f.args.len() == 2
                && !f.quoted
                && f.qualified_name.is_empty()
                && !f.distinct =>
        {
            let Expression::Cast(c) = unparen(&f.args[0]) else {
                return None;
            };
            let Expression::Literal(l) = unparen(&f.args[1]) else {
                return None;
            };
            let Literal::Number(k) = l.as_ref() else {
                return None;
            };
            (c, Some(k.parse::<u32>().ok()?))
        }
        _ => return None,
    };
    if c.format.is_some() || c.default.is_some() {
        return None;
    }
    let scale = decimal_scale(&c.to)?;
    if digits.is_some_and(|k| k < scale) {
        return None;
    }
    Some(c.this.clone())
}
