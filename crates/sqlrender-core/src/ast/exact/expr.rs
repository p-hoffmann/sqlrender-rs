use super::build::{
    agg, ascii_text, both, cast, collated, column, count_of, double_type, int, is_date, is_number,
    numeric_literal, paren, positive_integer, predicate, source_is, text, unary, unparen, FLOAT64,
};
use super::params::{case_mapped, has_parameter, upper_constant, upper_parameter};
use super::scope::{Clause, Col, Found, Mode, Scope, Source};
use super::select::{plain_agg, plain_star};
use super::text_guard::text_type;
use super::Result;
use crate::engine::label::{class, Class, Width};
use crate::engine::overrides::{Condition, OverrideConstruct, OverrideRule};
use crate::engine::rules::{decimal_literal, AliasClause, ArithOp, LiteralKind, Pair};
use crate::engine::semantics::{AliasRule, EngineSemantics, FnId, FnResult, IntDivision};
use crate::engine::types::{engine_type, NType, Operand, Typed};
use crate::engine::{Rewrite, Verdict};
use polyglot_sql::expressions::{
    AggFunc, Between, BinaryOp, Case, Cast, Column, CountFunc, DataType, Exists, GroupBy, In,
    IsNull, LikeOp, Literal, Ordered, TrimFunc, TrimPosition, UnaryFunc, UnaryOp, VarArgFunc,
    WindowFunction,
};
use polyglot_sql::traversal::ExpressionWalk;
use polyglot_sql::Expression;

impl Scope<'_, '_> {
    /// A select-list item, appended to `items` with the name the source gives its column
    /// ([`Translator::key`](super::scope::Translator::key)) and its operand, `*` and `t.*`
    /// expanded.
    pub(super) fn item(
        &self,
        e: Expression,
        mode: Mode,
        items: &mut Vec<(Expression, Col)>,
    ) -> Result<()> {
        let (name, this) = match e {
            Expression::Star(star) => {
                if !plain_star(&star) {
                    return self.tr.decline("* with options");
                }
                let sources: Vec<&Source> = match &star.table {
                    None => self.sources.iter().collect(),
                    Some(t) => match self.source(&t.name) {
                        Some(s) => vec![s],
                        None => return self.tr.decline("t.* of a table not in scope"),
                    },
                };
                for s in sources {
                    for c in &s.columns {
                        if let Err(m) = self.tr.pair.empty_text(&c.op) {
                            return self.tr.declined(m);
                        }
                        if let Err(m) = self.tr.pair.star_column(&c.op) {
                            return self.tr.declined(m);
                        }
                        let col = Col {
                            name: self.tr.key(&c.name),
                            ..c.clone()
                        };
                        items.push((column(&s.qualifier, c), col));
                    }
                }
                return Ok(());
            }
            Expression::Alias(a) => {
                if !a.column_aliases.is_empty() {
                    return self.tr.decline("alias with a column list");
                }
                (Some(self.tr.key(&a.alias.name)), a.this)
            }
            Expression::Column(c) => (Some(self.tr.key(&c.name.name)), Expression::Column(c)),
            e => (None, e),
        };
        // Only where the caller casts each output column to the source's type of it (trex's
        // view): natively the target's type of the literal is the column's, which no fact
        // verifies to be the source's (HANA → DuckDB declines it, `literal-select-item`).
        let literal = Some(unparen(&this)).filter(|_| self.tr.pair.caller_casts_output());
        let typed = match literal {
            Some(Expression::Literal(l)) => match l.as_ref() {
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
            // A string literal or an integer literal (within what both engines read as
            // written), cast to the source's type of it, so that the target does not type it
            // by its length or value (see "Output columns").
            let (e, op) = self.expr(this, Clause::Other)?;
            let name = match (name, mode) {
                (Some(name), _) => name,
                (None, Mode::Cte) => {
                    return self
                        .tr
                        .decline("WITH query column without a name (alias it)")
                }
                (None, _) => String::new(),
            };
            items.push((
                cast(e, to),
                Col {
                    name,
                    op,
                    as_double: false,
                },
            ));
            return Ok(());
        }
        if mode == Mode::Top && self.tr.pair.caller_casts_output() {
            if let Some(inner) = self.decimal_output(&this) {
                // See "Decimal output columns".
                let (e, op) = self.expr(inner, Clause::Other)?;
                let number = |n: &NType| matches!(n, NType::Int { .. } | NType::Float { bits: 64 });
                let Operand::Typed(t) = &op else {
                    return self
                        .tr
                        .decline(format_args!("CAST of {:?} to DECIMAL", class(&op)));
                };
                if !(number(&t.src) && number(&t.dst)) {
                    return self
                        .tr
                        .decline(format_args!("CAST of {:?} to DECIMAL", class(&op)));
                }
                // Of no type the translation compares, orders or computes: the caller's cast
                // makes it the source's decimal.
                let op = Operand::Typed(Typed {
                    src: NType::Opaque("DECIMAL".to_string()),
                    dst: t.dst.clone(),
                    cast_dst: None,
                });
                items.push((
                    e,
                    Col {
                        name: name.unwrap_or_default(),
                        op,
                        as_double: false,
                    },
                ));
                return Ok(());
            }
        }
        if matches!(unparen(&this), Expression::Literal(_) | Expression::Null(_)) {
            // The engines' types of a bare literal differ (and HANA has no NULL type).
            return self.tr.decline("literal or NULL as a select-list item");
        }
        let bare_column = matches!(this, Expression::Column(_));
        let (e, op) = self.expr(this, Clause::Other)?;
        let pair = self.tr.pair;
        // A value of types without known semantics is returned only as a bare column.
        if !pair.outputs(&op) || (!pair.known(&op) && !bare_column) {
            return self
                .tr
                .decline(format_args!("select-list item of {:?}", class(&op)));
        }
        let name = match (name, mode) {
            (Some(name), _) => name,
            (None, Mode::Cte) => {
                return self
                    .tr
                    .decline("WITH query column without a name (alias it)")
            }
            (None, _) => String::new(),
        };
        items.push((
            e,
            Col {
                name,
                op,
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

    /// Whether `c` is a target column the view converts (a HANA `DECIMAL`, written
    /// `CAST(… AS DOUBLE)`) of this scope's tables or of those around it.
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
        let k = self.tr.key(qualifier);
        self.sources.iter().find(|s| s.key == k)
    }

    /// The column `name` of `table` (or of any table), in this scope or the ones around it.
    pub(super) fn find(&self, table: Option<&str>, name: &str) -> Result<Option<Found>> {
        crate::stack::grow(|| self.find_at(table, name))
    }

    pub(super) fn find_at(&self, table: Option<&str>, name: &str) -> Result<Option<Found>> {
        let in_source = |s: &Source| -> Result<Option<Found>> {
            let mut found = s
                .columns
                .iter()
                .filter(|col| self.tr.key(&col.name) == name);
            match (found.next(), found.next()) {
                (Some(col), None) => Ok(Some((
                    column(&s.qualifier, col),
                    col.op.clone(),
                    s.qualifier.clone(),
                ))),
                (None, _) => Ok(None),
                (Some(_), Some(_)) => self.tr.decline(format_args!(
                    "column name ambiguous by case on {}",
                    self.tr.to_name()
                )),
            }
        };
        let hit = match table {
            Some(t) => match self.source(t) {
                Some(s) => match in_source(s)? {
                    Some(hit) => Some(hit),
                    None => {
                        return self
                            .tr
                            .decline(format_args!("column unknown to {}", self.tr.to_name()))
                    }
                },
                None => None,
            },
            None => {
                let mut hit = None;
                for s in self.sources {
                    if let Some(e) = in_source(s)? {
                        if hit.is_some() {
                            return self.tr.decline("column in more than one table");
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
                return self
                    .tr
                    .decline("outer column whose table name a subquery reuses");
            }
        }
        Ok(hit)
    }

    pub(super) fn column(&self, c: Column, clause: Clause) -> Result<(Expression, Operand)> {
        if c.join_mark {
            return self.tr.decline("(+) join marker");
        }
        let k = self.tr.key(&c.name.name);
        if c.table.is_none() && clause != Clause::Other && self.aliases.contains(&k) {
            // A bare alias of `ORDER BY` or `GROUP BY` is read by `alias_item`. Here the name
            // is in an expression of `ORDER BY` or `GROUP BY`, or a bare `GROUP BY` name that is
            // a column too, where the source reads a column of the query's own tables first
            // (`Pair::alias`). Which `HAVING` reads on the target is not verified.
            if clause == Clause::Having {
                return self.tr.decline("HAVING name of a select-list alias");
            }
            // Written as the column: only where the source reads the column there.
            if clause == Clause::OrderBy
                && self.tr.pair.from.queries.order_by_alias_in_expression != AliasRule::ColumnFirst
            {
                return self.tr.decline(
                    "ORDER BY expression with a select-list alias (the source reads it other \
                     than as the column, or how is unverified)",
                );
            }
            // Written as the column: only where the source reads the column there too.
            if clause == Clause::GroupBy
                && !matches!(
                    self.tr.pair.alias(AliasClause::GroupBy),
                    AliasRule::ColumnFirst | AliasRule::NotAllowed
                )
            {
                return self.tr.decline(
                    "GROUP BY name of a select-list alias (the source may read the alias first)",
                );
            }
            if !self.own_column(&k) {
                return self
                    .tr
                    .decline("GROUP BY or ORDER BY expression with a select-list alias");
            }
        }
        match self.find(c.table.as_ref().map(|t| t.name.as_str()), &k)? {
            // A text column may be `''` on one engine and `NULL` on the other.
            Some((e, op, _)) => match self.tr.pair.empty_text(&op) {
                Ok(()) => Ok((e, op)),
                Err(m) => self.tr.declined(m),
            },
            None => self
                .tr
                .decline(format_args!("column unknown to {}", self.tr.to_name())),
        }
    }

    /// A condition (`WHERE`, `ON`, an operand of `AND`, `OR`, `NOT`).
    pub(super) fn condition(&self, e: Expression) -> Result<Expression> {
        self.condition_in(e, Clause::Other)
    }

    pub(super) fn condition_in(&self, e: Expression, clause: Clause) -> Result<Expression> {
        match self.expr(e, clause)? {
            (e, Operand::Predicate) => Ok(e),
            _ => self.tr.decline("condition that is not a predicate"),
        }
    }

    /// Whether a table of this query (not one around it) has a column `name`
    /// ([`Translator::key`](super::scope::Translator::key)).
    pub(super) fn own_column(&self, name: &str) -> bool {
        self.sources
            .iter()
            .any(|s| s.columns.iter().any(|c| self.tr.key(&c.name) == name))
    }

    /// Declines a bare select-list alias in `ORDER BY` where the source does not read it as
    /// the select item (`Pair::alias`), or would fail on it: a `*` of the query has a column of
    /// its name and the source fails on a name two output columns have.
    fn order_by_alias_read(&self, k: &str) -> Result<()> {
        if self.tr.pair.alias(AliasClause::OrderBy) != AliasRule::AliasFirst {
            return self.tr.decline(
                "ORDER BY name of a select-list alias (the source reads it other than as the \
                 select item, or how is unverified)",
            );
        }
        if self.tr.pair.from.queries.order_by_ambiguous_fails && self.has_star && self.own_column(k)
        {
            return self.tr.decline(
                "ORDER BY name of a select-list alias that a column of * also has (ambiguous)",
            );
        }
        Ok(())
    }

    /// The select item `e` names, where DuckDB reads `e` as it (see "Select-list aliases"): `e`
    /// a bare unqualified name that is a select-list alias, in `ORDER BY`, or in `GROUP BY`
    /// where no table of the query has a column of that name (DuckDB reads the column first).
    /// None where `e` is read as an expression.
    pub(super) fn alias_item(&self, e: &Expression, clause: Clause) -> Result<Option<Expression>> {
        // The source reads `(a)` as `a`.
        let Expression::Column(c) = unparen(e) else {
            return Ok(None);
        };
        let k = self.tr.key(&c.name.name);
        if c.table.is_some() || c.join_mark || !self.aliases.contains(&k) {
            return Ok(None);
        }
        match clause {
            Clause::OrderBy => self.order_by_alias_read(&k)?,
            Clause::GroupBy if !self.own_column(&k) => {
                // Read as the select item only where the source reads aliases there.
                if !matches!(
                    self.tr.pair.alias(AliasClause::GroupBy),
                    AliasRule::AliasFirst | AliasRule::ColumnFirst
                ) {
                    return self.tr.decline(
                        "GROUP BY name that is only a select-list alias (the source reads no \
                         alias there, or how is unverified)",
                    );
                }
            }
            _ => return Ok(None),
        }
        let mut named = self.items.iter().filter(|(name, _)| *name == k);
        let item = match (named.next(), named.next()) {
            (Some((_, item)), None) => item,
            _ => {
                return self
                    .tr
                    .decline("select-list alias used for more than one item")
            }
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
            return self
                .tr
                .decline("GROUP BY or ORDER BY alias of an aggregate or window function");
        }
        Ok(Some(item.clone()))
    }

    /// The expressions of a `GROUP BY`, as written for the target, and whether all are equal
    /// only when equal in bits (`Pair::same_bits`).
    pub(super) fn group_by(&self, g: GroupBy) -> Result<(Vec<Expression>, bool)> {
        if g.all.is_some() || g.totals {
            return self.tr.decline("GROUP BY ALL");
        }
        let mut exprs = Vec::with_capacity(g.expressions.len());
        let mut all_exact = true;
        for e in g.expressions {
            if matches!(unparen(&e), Expression::Literal(_)) {
                return self.tr.decline("GROUP BY position");
            }
            if matches!(
                unparen(&e),
                Expression::Parameter(_) | Expression::Placeholder(_)
            ) {
                return self.parameter_key();
            }
            let (item, clause) = match self.alias_item(&e, Clause::GroupBy)? {
                Some(item) => (item, Clause::Other),
                None => (e, Clause::GroupBy),
            };
            if has_parameter(&item) {
                return self.tr.decline("parameter in a GROUP BY item");
            }
            let (e, op) = self.expr(item, clause)?;
            if !self.tr.pair.groups(&op).agrees() {
                return self.tr.decline(format_args!("GROUP BY {:?}", class(&op)));
            }
            all_exact &= self.tr.pair.same_bits(&op);
            exprs.push(e);
        }
        Ok((exprs, all_exact))
    }

    /// Whether `by` (expressions as written for the target) holds every `GROUP BY` expression of
    /// this `SELECT`: no two of its rows are then equal in `by`, so an order by `by` is total.
    /// Not when a key is a float (`Pair::same_bits`): a group of -0.0 and 0.0 may show either.
    pub(super) fn total(&self, by: &[&Expression]) -> bool {
        self.keys
            .is_some_and(|keys| keys.iter().all(|k| by.contains(&k)))
    }

    /// An `ORDER BY` item, with the source's `NULL` order written out where the target would
    /// sort them otherwise.
    pub(super) fn ordered(&self, ord: Ordered, clause: Clause) -> Result<Ordered> {
        if ord.with_fill.is_some() || ord.nulls_auto {
            return self.tr.decline("ORDER BY option");
        }
        if matches!(unparen(&ord.this), Expression::Literal(_)) {
            return self.tr.decline("ORDER BY position");
        }
        if matches!(
            unparen(&ord.this),
            Expression::Parameter(_) | Expression::Placeholder(_)
        ) {
            return self.parameter_key();
        }
        let (this, op) = self.expr(ord.this, clause)?;
        let pair = self.tr.pair;
        let this = match pair.orders(&op) {
            // Ordered in the target's collation that orders as the source does.
            Verdict::Rewrite(Rewrite::Collate(name)) => collated(this, name),
            v if v.agrees() => this,
            _ => match pair.checked_text_order(&op) {
                // Text that orders alike where it is printable ASCII (see "Text order").
                Some(check) => self.tr.ascii_order_key(&check, this)?,
                None => return self.tr.decline(format_args!("ORDER BY {:?}", class(&op))),
            },
        };
        // The source's `NULL` order, written where the engines' defaults differ
        // (`Rewrite::NullsExplicit`) or the source wrote it (`Pair::nulls`).
        let nulls_first = match pair.nulls(ord.desc, ord.nulls_first) {
            Ok(nulls_first) => nulls_first,
            Err(message) => return self.tr.declined(message),
        };
        let mut item = if ord.desc {
            Ordered::desc(this)
        } else {
            Ordered::asc(this)
        };
        item.nulls_first = nulls_first;
        Ok(item)
    }

    /// A parameter as a bare `GROUP BY` or `ORDER BY` item, which the source may read as a
    /// position.
    pub(super) fn parameter_key<T>(&self) -> Result<T> {
        self.tr.decline(format_args!(
            "parameter as a GROUP BY or ORDER BY item ({} may read it as a position)",
            self.tr.source_display()
        ))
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

    /// [`Self::pair`], and the operands.
    pub(super) fn pair_classes(
        &self,
        left: Expression,
        right: Expression,
        clause: Clause,
    ) -> Result<(BinaryOp, Operand, Operand)> {
        let (left, l) = self.expr(left, clause)?;
        let (right, r) = self.expr(right, clause)?;
        if !self.tr.pair.compare(&l, &r).agrees() {
            return self.tr.decline(format_args!(
                "comparison of {:?} and {:?} ({} and {} convert differently)",
                class(&l),
                class(&r),
                self.tr.source_display(),
                self.tr.to_name()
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
                return self.case_mapping(FnId::Upper);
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
    /// This is the only place `upper` is translated, in the form the pair's override admits
    /// (`hana-upper-ascii-constant`): with it, every text parameter of the statement must have
    /// an ASCII value where the override says so (the engines map the case of non-ASCII text
    /// differently: `upper('ﬁ')`, `upper('ſ')`, `upper('ı')`, …), wherever the parameter is.
    pub(super) fn case_operand(&self, e: Expression, clause: Clause) -> Result<Expression> {
        match e {
            Expression::Paren(p) => Ok(paren(self.case_operand(p.this, clause)?)),
            Expression::Upper(f) => {
                let Some(params_ascii) = self.upper_admitted() else {
                    return self.case_mapping(FnId::Upper);
                };
                if params_ascii {
                    self.tr.upper.set(true);
                }
                Ok(Expression::Upper(unary(
                    self.text(f.this, clause, "upper")?,
                )))
            }
            e => self.text(e, clause, "comparison with upper"),
        }
    }

    /// Whether the pair admits `upper` in the form "Case mapping" describes, and if so whether
    /// every text parameter must then be ASCII (the override's `params_ascii`).
    pub(super) fn upper_admitted(&self) -> Option<bool> {
        let rule = self
            .tr
            .pair
            .override_rule(OverrideConstruct::Function(FnId::Upper));
        match rule {
            Some(OverrideRule::AllowOnly(Condition::UpperAgainstAsciiUpperConstant {
                params_ascii,
                ..
            })) => Some(params_ascii),
            _ => None,
        }
    }

    /// `upper` or `lower` (`f`) other than as the pair admits it: the override's message, else
    /// the pair's rule's.
    pub(super) fn case_mapping<T>(&self, f: FnId) -> Result<T> {
        let pair = self.tr.pair;
        match pair.override_rule(OverrideConstruct::Function(f)) {
            Some(OverrideRule::Decline(m)) => return self.tr.declined(m),
            Some(OverrideRule::AllowOnly(c)) => return self.tr.declined(c.declines()),
            _ => {}
        }
        match pair.function(f, &[], None) {
            Verdict::Declines(m) => self.tr.declined(m.into_owned()),
            _ => self
                .tr
                .decline(format_args!("{f:?} other than in a comparison")),
        }
    }

    /// `<`, `<=`, `>` or `>=`: also ordered alike (`Pair::inequality`).
    pub(super) fn inequality(&self, op: BinaryOp, clause: Clause) -> Result<Box<BinaryOp>> {
        let (op, l, r) = self.pair_classes(op.left, op.right, clause)?;
        let ordered = self
            .tr
            .pair
            .inequality(&l, ascii_text(&op.left), &r, ascii_text(&op.right));
        if !ordered.agrees() {
            return self.tr.declined(self.tr.pair.text_order_message());
        }
        Ok(Box::new(op))
    }

    pub(super) fn logical(&self, op: BinaryOp, clause: Clause) -> Result<Box<BinaryOp>> {
        Ok(Box::new(BinaryOp::new(
            self.condition_in(op.left, clause)?,
            self.condition_in(op.right, clause)?,
        )))
    }

    /// An operand of `+`, `-`, `*`, `/`, `||` and of calls: not `NULL` or a predicate, of
    /// types both engines know.
    pub(super) fn operand(&self, e: Expression, clause: Clause) -> Result<(Expression, Operand)> {
        let (e, op) = self.expr(e, clause)?;
        if !self.tr.pair.known(&op) || op == Operand::Null {
            return self.tr.decline(format_args!("operand of {:?}", class(&op)));
        }
        Ok((e, op))
    }

    /// `+`, `-` or `*` (`arith`): the operation, its result, and its operands.
    pub(super) fn arithmetic(
        &self,
        op: BinaryOp,
        clause: Clause,
        arith: ArithOp,
    ) -> Result<(Box<BinaryOp>, Operand, Operand, Operand)> {
        let (left, l) = self.operand(op.left, clause)?;
        let (right, r) = self.operand(op.right, clause)?;
        if self.tr.holds_fewer(&l) || self.tr.holds_fewer(&r) {
            return self.tr.declined(self.tr.pair.narrow_int_message());
        }
        if self.tr.pair.arith_fails_on_target(&l) || self.tr.pair.arith_fails_on_target(&r) {
            return self.tr.declined(self.tr.pair.narrow_arith_message());
        }
        // Of integers whose overflow may differ, with the pair's own reason (`Pair::arithmetic`).
        let pair = self.tr.pair;
        if pair.declines_for_overflow(&pair.arithmetic(arith, &l, &r, true)) {
            return self.tr.declined(pair.overflow_message());
        }
        let Some(result) = self.arithmetic_result(arith, &l, &r) else {
            return self.tr.decline(format_args!(
                "arithmetic on {:?} and {:?}",
                class(&l),
                class(&r)
            ));
        };
        Ok((Box::new(BinaryOp::new(left, right)), result, l, r))
    }

    /// The operand `l op r` gives (`+`, `-`, `*`), where both engines compute it alike
    /// (`Pair::arithmetic`; the zero sign of a `*` is checked where `E::Mul` knows whether a
    /// side is a positive integer literal): integers in the integer both convert them to;
    /// otherwise a 64-bit float, of 64-bit floats and integers of at most 32 bits (which a
    /// `DOUBLE` holds exactly; not a 32-bit float, whose arithmetic no probe verifies).
    pub(super) fn arithmetic_result(
        &self,
        op: ArithOp,
        l: &Operand,
        r: &Operand,
    ) -> Option<Operand> {
        let pair = self.tr.pair;
        if !pair.arithmetic(op, l, r, true).agrees() {
            return None;
        }
        let int = |op: &Operand| {
            matches!(op, Operand::Typed(t)
                if matches!((&t.src, &t.dst), (NType::Int { .. }, NType::Int { .. })))
        };
        if int(l) && int(r) {
            return pair.unify(&[l.clone(), r.clone()]);
        }
        let float = |op: &Operand| class(op) == Class::Double;
        let narrow = |op: &Operand| class(op) == Class::Int(Width::Narrow);
        let exact = (float(l) || narrow(l)) && (float(r) || narrow(r));
        exact.then(|| both(FLOAT64))
    }

    /// The single operand of a call, which must be one `ok` accepts.
    pub(super) fn arg(
        &self,
        e: Expression,
        clause: Clause,
        what: &str,
        ok: impl Fn(&Operand) -> bool,
    ) -> Result<(Expression, Operand)> {
        let (e, op) = self.operand(e, clause)?;
        if !ok(&op) {
            return self.tr.decline(format_args!("{what} of {:?}", class(&op)));
        }
        Ok((e, op))
    }

    /// An operand that is text on both engines.
    pub(super) fn text(&self, e: Expression, clause: Clause, what: &str) -> Result<Expression> {
        Ok(self.arg(e, clause, what, is_text)?.0)
    }

    /// An operand that is a date on the target and a date (or its midnight) on the source.
    pub(super) fn date(&self, e: Expression, clause: Clause, what: &str) -> Result<Expression> {
        let date = |op: &Operand| {
            matches!(op, Operand::Typed(t)
                if t.dst == NType::Date
                    && matches!(t.src, NType::Date | NType::Timestamp { .. }))
        };
        Ok(self.arg(e, clause, what, date)?.0)
    }

    /// A subquery (`IN`, `EXISTS`), seeing this scope's tables.
    pub(super) fn subquery(&self, e: Expression, mode: Mode) -> Result<(Expression, Vec<Col>)> {
        let Expression::Select(s) = e else {
            return self
                .tr
                .decline(format_args!("{} as a subquery", e.variant_name()));
        };
        // The order of rows in IN or EXISTS is not read: an inner order is not needed.
        let (s, cols, _) = self
            .tr
            .select(self.tr.parts(*s)?, self.ctes, mode, Some(self))?;
        Ok((Expression::Select(Box::new(s)), cols))
    }

    /// An expression as written for the target, and its operand. One level of the
    /// translation's recursion: on a new stack segment if little is left (see `stack.rs`), so
    /// the deepest statement polyglot's guard accepts translates on any thread.
    pub(super) fn expr(&self, e: Expression, clause: Clause) -> Result<(Expression, Operand)> {
        crate::stack::grow(|| self.expr_at(e, clause))
    }

    /// A literal both engines read as written (`Pair::literal`), and its operand.
    pub(super) fn literal(&self, l: Literal) -> Result<(Expression, Operand)> {
        let pair = self.tr.pair;
        if matches!(&l, Literal::String(s) if s.is_empty()) {
            // `''` is `NULL` on an engine that reads it so (`Pair::empty_text`).
            if let Err(m) = pair.empty_text(&both(text())) {
                return self.tr.declined(m);
            }
        }
        let read = |kind: LiteralKind| pair.literal(&kind).agrees();
        let op = match &l {
            Literal::String(s) if read(LiteralKind::Text(s)) => Some(both(text())),
            Literal::Number(n) if is_number(n) => {
                if n.contains('.') {
                    // Leading zeros are not digits of the value.
                    let digits = n.trim_start_matches('0');
                    decimal_literal(n)
                        .filter(|_| read(LiteralKind::Decimal(digits)))
                        .map(both)
                } else {
                    n.parse::<i128>()
                        .ok()
                        .filter(|&v| read(LiteralKind::Integer(v)))
                        .map(|_| both(int(32)))
                }
            }
            Literal::Date(d) if is_date(d) && read(LiteralKind::Date) => Some(both(NType::Date)),
            _ => None,
        };
        match op {
            Some(op) => Ok((Expression::Literal(Box::new(l)), op)),
            None => self
                .tr
                .decline("literal outside INTEGER, 18 decimal digits or a DATE"),
        }
    }

    pub(super) fn expr_at(&self, e: Expression, clause: Clause) -> Result<(Expression, Operand)> {
        use Expression as E;
        match e {
            E::Column(c) => self.column(*c, clause),
            E::Literal(l) => self.literal(*l),
            E::Null(n) => Ok((E::Null(n), Operand::Null)),
            E::Paren(p) => {
                let (this, op) = self.expr(p.this, clause)?;
                Ok((paren(this), op))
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
                let (this, op) = self.expr(n.this, clause)?;
                if op == Operand::Predicate {
                    return self.tr.decline("IS NULL of a predicate");
                }
                predicate(E::IsNull(Box::new(IsNull {
                    this,
                    not: n.not,
                    postfix_form: false,
                })))
            }
            E::Between(b) => {
                if b.symmetric.is_some() {
                    return self.tr.decline("BETWEEN SYMMETRIC");
                }
                let (this, c) = self.expr(b.this, clause)?;
                let (low, l) = self.expr(b.low, clause)?;
                let (high, h) = self.expr(b.high, clause)?;
                let pair = self.tr.pair;
                if !pair.compare(&c, &l).agrees() || !pair.compare(&c, &h).agrees() {
                    return self.tr.decline(format_args!(
                        "BETWEEN of {:?}, {:?} and {:?}",
                        class(&c),
                        class(&l),
                        class(&h)
                    ));
                }
                let ordered = |x: &Operand, e: &Expression| {
                    pair.inequality(&c, ascii_text(&this), x, ascii_text(e))
                        .agrees()
                };
                if !ordered(&l, &low) || !ordered(&h, &high) {
                    return self.tr.declined(pair.text_order_message());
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
                    return self.tr.decline("IN option");
                }
                if case_mapped(&i.this) {
                    // `upper(s) [NOT] IN (…)` of constants (see "Case mapping").
                    let constant =
                        |e: &Expression| upper_constant(e) || upper_parameter(e).is_some();
                    if i.query.is_some()
                        || i.expressions.is_empty()
                        || !i.expressions.iter().all(constant)
                    {
                        return self.case_mapping(FnId::Upper);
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
                let (this, op) = self.expr(i.this, clause)?;
                let pair = self.tr.pair;
                let mut expressions = Vec::with_capacity(i.expressions.len());
                for e in i.expressions {
                    let (e, c) = self.expr(e, clause)?;
                    if !pair.compare(&op, &c).agrees() {
                        return self.tr.decline(format_args!(
                            "IN of {:?} and {:?}",
                            class(&op),
                            class(&c)
                        ));
                    }
                    expressions.push(e);
                }
                let query = match i.query {
                    None => None,
                    Some(q) => {
                        let (q, cols) = self.subquery(q, Mode::In)?;
                        if !pair.compare(&op, &cols[0].op).agrees() {
                            return self.tr.decline(format_args!(
                                "IN of {:?} and {:?}",
                                class(&op),
                                class(&cols[0].op)
                            ));
                        }
                        Some(q)
                    }
                };
                if query.is_some() != expressions.is_empty() {
                    return self.tr.decline("IN of a list and a query");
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
                let (op, result, _, _) = self.arithmetic(*op, clause, ArithOp::Add)?;
                Ok((E::Add(op), result))
            }
            E::Sub(op) => {
                let (op, result, _, _) = self.arithmetic(*op, clause, ArithOp::Sub)?;
                Ok((E::Sub(op), result))
            }
            E::Mul(op) => {
                let (op, result, l, r) = self.arithmetic(*op, clause, ArithOp::Mul)?;
                // A zero product of a float may be -0.0 on one engine only, unless one side is
                // a positive integer literal.
                let positive = positive_integer(&op.left) || positive_integer(&op.right);
                let float = source_is(&result, |n| matches!(n, NType::Float { .. }));
                if float
                    && !self
                        .tr
                        .pair
                        .arithmetic(ArithOp::Mul, &l, &r, positive)
                        .agrees()
                {
                    return self.tr.declined(self.tr.pair.multiply_message());
                }
                Ok((E::Mul(op), result))
            }
            E::Div(op) => {
                let numeric = |op: &Operand| {
                    source_is(op, |n| {
                        matches!(n, NType::Int { .. } | NType::Float { bits: 64 })
                    })
                };
                let literal = numeric_literal(&op.right)
                    || matches!(unparen(&op.right), E::Neg(n) if numeric_literal(&n.this));
                if literal {
                    let (left, l) = self.arg(op.left, clause, "/", numeric)?;
                    let (right, r) = self.arg(op.right, clause, "/", numeric)?;
                    let positive = positive_integer(&right);
                    return self.divided(left, &l, right, &r, positive);
                }
                // A divisor that is not a literal: as written where the pair's rule agrees,
                // else checked (see "Division"). Each operand is walked once, for both: walked
                // again for the checked division, a chain of n divisions would be walked 2^n
                // times. The right one only where either needs it.
                let numeric_arg =
                    |walked: &Result<(Expression, Operand)>| -> Result<(Expression, Operand)> {
                        let (e, op) = walked.clone()?;
                        if !numeric(&op) {
                            return self.tr.decline(format_args!("/ of {:?}", class(&op)));
                        }
                        Ok((e, op))
                    };
                let left_walked = self.operand(op.left.clone(), clause);
                let mut right_walked = None;
                let plain = numeric_arg(&left_walked).and_then(|l| {
                    let r = right_walked.insert(self.operand(op.right.clone(), clause));
                    Ok((l, numeric_arg(r)?))
                });
                let plain = match plain {
                    Ok(((left, l), (right, r))) => match quotient(self.tr.pair, &l, &r, false) {
                        Ok(_) => return self.divided(left, &l, right, &r, false),
                        Err(message) => Ok(message),
                    },
                    Err(e) => Err(e),
                };
                if let Some(quotient) =
                    self.checked_division(op.left, left_walked, op.right, right_walked, clause)?
                {
                    return Ok(quotient);
                }
                // Where a zero quotient's sign differs, that is why any such `/` declines;
                // else the operand's or the rule's own reason.
                let pair = self.tr.pair;
                if pair.from.numeric.signed_zero != pair.to.numeric.signed_zero {
                    return self.tr.declined(pair.divide_message());
                }
                match plain {
                    Ok(message) => self.tr.declined(message),
                    Err(e) => Err(e),
                }
            }
            E::Neg(op) => {
                let (this, op) = self.operand(op.this, clause)?;
                if self.tr.holds_fewer(&op) {
                    return self.tr.declined(self.tr.pair.narrow_int_message());
                }
                if self.tr.pair.arith_fails_on_target(&op) {
                    return self.tr.declined(self.tr.pair.narrow_arith_message());
                }
                // A numeric literal is an integer or a decimal on the source: never -0.0.
                let literal = numeric_literal(&this);
                let pair = self.tr.pair;
                let zero = source_is(&op, |n| {
                    matches!(n, NType::Float { bits: 64 } | NType::Decimal { .. })
                });
                if zero && !literal && !pair.negate(&op, false).agrees() {
                    return self.tr.declined(pair.negative_zero_message());
                }
                let int = source_is(&op, |n| matches!(n, NType::Int { .. }));
                let negated = pair.negate(&op, literal);
                if int && pair.declines_for_overflow(&negated) {
                    return self.tr.declined(pair.overflow_message());
                }
                if (!int && !literal) || !negated.agrees() {
                    return self.tr.decline(format_args!("unary - of {:?}", class(&op)));
                }
                Ok((
                    E::Neg(Box::new(UnaryOp {
                        this,
                        inferred_type: None,
                    })),
                    op,
                ))
            }
            E::Case(c) => self.case(*c, clause),
            E::Coalesce(f) => {
                let mut args = Vec::with_capacity(f.expressions.len());
                let mut ops = Vec::with_capacity(f.expressions.len());
                for e in f.expressions {
                    let (e, op) = self.expr(e, clause)?;
                    args.push(e);
                    ops.push(op);
                }
                let Some(op) = self.tr.pair.unify(&ops) else {
                    let classes: Vec<Class> = ops.iter().map(class).collect();
                    return self.tr.decline(format_args!("coalesce of {classes:?}"));
                };
                Ok((
                    E::Coalesce(Box::new(VarArgFunc {
                        expressions: args,
                        original_name: None,
                        inferred_type: None,
                    })),
                    op,
                ))
            }
            E::Cast(c) => self.cast(*c, clause),
            E::Count(c) => self.count(*c, clause),
            E::Sum(a) => self.sum(*a, clause, |sum| sum),
            E::Avg(a) => self.avg(*a, clause, |e| e),
            E::Min(a) => {
                let (this, op) = self.aggregate(*a, clause, FnId::Min, "min")?;
                Ok((E::Min(Box::new(agg(this))), op))
            }
            E::Max(a) => {
                let (this, op) = self.aggregate(*a, clause, FnId::Max, "max")?;
                Ok((E::Max(Box::new(agg(this))), op))
            }
            E::WindowFunction(w) => self.window(*w, clause),
            E::Trim(t) => {
                if t.characters.is_some()
                    || t.position != TrimPosition::Both
                    || t.position_explicit
                    || t.sql_standard_syntax
                {
                    return self.tr.decline("trim with characters or a side");
                }
                let pair = self.tr.pair;
                let trims = |op: &Operand| {
                    is_text(op)
                        && pair
                            .function(FnId::Trim, std::slice::from_ref(op), None)
                            .agrees()
                };
                let (this, _) = self.arg(t.this, clause, "trim", trims)?;
                Ok((
                    E::Trim(Box::new(TrimFunc {
                        this,
                        characters: None,
                        position: TrimPosition::Both,
                        sql_standard_syntax: false,
                        position_explicit: false,
                        inferred_type: None,
                    })),
                    both(text()),
                ))
            }
            E::Year(f) => self.date_part(f.this, clause, FnId::Year, "year", E::Year),
            E::Month(f) => self.date_part(f.this, clause, FnId::Month, "month", E::Month),
            E::Day(f) => self.date_part(f.this, clause, FnId::Day, "day", E::Day),
            E::Function(f) => self.function(*f, clause),
            E::RegexpLike(r) if self.tr.match_name(&r).is_some() => self.regexp_like(*r, clause),
            E::Upper(_) => self.case_mapping(FnId::Upper),
            E::Lower(f) => {
                // Checked: of printable ASCII text only (see "Case mapping").
                let Some(check) = self.tr.pair.checked_lower() else {
                    return self.case_mapping(FnId::Lower);
                };
                // `lower` of a checked `lower` reads printable ASCII text (or the check has
                // failed): written as it is, its operand once. Checked again, nested `lower`s
                // would write their operand 4^n times; through other calls, at most one more
                // checked `lower` (16 copies).
                let inner = matches!(unparen(&f.this), E::Lower(_));
                let twice_below = |x: &Expression| match x {
                    E::Lower(l) => l.this.contains(|y| matches!(y, E::Lower(_))),
                    _ => false,
                };
                if !inner && f.this.contains(twice_below) {
                    return self
                        .tr
                        .decline("lower of a lower of a lower, other than each directly");
                }
                let s = self.text(f.this, clause, "lower")?;
                if inner {
                    return Ok((
                        E::Lower(Box::new(UnaryFunc {
                            this: s,
                            original_name: None,
                            inferred_type: None,
                        })),
                        both(text()),
                    ));
                }
                Ok((self.tr.ascii_lower(&check, s)?, both(text())))
            }
            E::Parameter(p) => self.tr.parameter(&p),
            E::Placeholder(_) => self.tr.decline(format_args!(
                "? parameter ({} numbers it by its place in the text; use $n)",
                self.tr.source_display()
            )),
            other => self.tr.decline(format_args!(
                "{} expression (no verified {} mapping)",
                other.variant_name(),
                self.tr.to_name()
            )),
        }
    }

    pub(super) fn like(&self, l: LikeOp, clause: Clause) -> Result<Box<LikeOp>> {
        if l.escape.is_some() || l.quantifier.is_some() {
            return self.tr.decline("LIKE with ESCAPE or a quantifier");
        }
        // `_` is one character: a code point on DuckDB, possibly a UTF-16 unit on HANA. Whether
        // either engine reads `\` as an escape without `ESCAPE` is not verified; text that the
        // engines compare differently declines with the pair's message (`Pair::like`).
        let pattern = match &l.right {
            Expression::Literal(p) => match p.as_ref() {
                Literal::String(s) if !s.contains(['_', '\\']) => Some(s.as_str()),
                _ => None,
            },
            _ => None,
        };
        let Some(pattern) = pattern else {
            return self
                .tr
                .decline("LIKE pattern other than a literal without _ or \\");
        };
        if let Verdict::Declines(m) = self.tr.pair.like(pattern) {
            return self.tr.declined(m.into_owned());
        }
        Ok(Box::new(LikeOp {
            left: self.text(l.left, clause, "LIKE")?,
            right: self.text(l.right, clause, "LIKE pattern")?,
            escape: None,
            quantifier: None,
            inferred_type: None,
        }))
    }

    pub(super) fn case(&self, c: Case, clause: Clause) -> Result<(Expression, Operand)> {
        crate::stack::grow(|| self.case_at(c, clause))
    }

    pub(super) fn case_at(&self, c: Case, clause: Clause) -> Result<(Expression, Operand)> {
        let operand = match c.operand {
            None => None,
            Some(o) => Some(self.expr(o, clause)?),
        };
        let mut whens = Vec::with_capacity(c.whens.len());
        let mut ops = Vec::with_capacity(c.whens.len() + 1);
        for (when, then) in c.whens {
            let when = match &operand {
                None => self.condition_in(when, clause)?,
                Some((_, op)) => {
                    let (when, w) = self.expr(when, clause)?;
                    if !self.tr.pair.compare(op, &w).agrees() {
                        return self.tr.decline(format_args!(
                            "CASE of {:?} WHEN {:?}",
                            class(op),
                            class(&w)
                        ));
                    }
                    when
                }
            };
            let (then, t) = self.expr(then, clause)?;
            ops.push(t);
            whens.push((when, then));
        }
        let else_ = match c.else_ {
            None => None,
            Some(e) => {
                let (e, op) = self.expr(e, clause)?;
                ops.push(op);
                Some(e)
            }
        };
        let Some(result) = self.tr.pair.unify(&ops) else {
            let classes: Vec<Class> = ops.iter().map(class).collect();
            return self.tr.decline(format_args!("CASE results of {classes:?}"));
        };
        Ok((
            Expression::Case(Box::new(Case {
                operand: operand.map(|(e, _)| e),
                whens,
                else_,
                comments: Vec::new(),
                inferred_type: None,
            })),
            result,
        ))
    }

    pub(super) fn cast(&self, c: Cast, clause: Clause) -> Result<(Expression, Operand)> {
        if c.format.is_some() || c.default.is_some() {
            return self.tr.decline("CAST with a format or default");
        }
        // A `'yyyy-mm-dd'` literal as a DATE reads alike on both (`Pair::cast` does not see
        // literals), where each engine's `DATE` is a date (`Pair::date_cast`).
        if c.to == DataType::Date {
            if let Err(m) = self.tr.pair.date_cast() {
                return self.tr.declined(m);
            }
            if let Expression::Literal(l) = &c.this {
                if matches!(l.as_ref(), Literal::String(s) if is_date(s)) {
                    return Ok((cast(c.this, DataType::Date), both(NType::Date)));
                }
            }
        }
        let (this, from) = self.operand(c.this, clause)?;
        // A common text type is the whole text only where the source's cast keeps it
        // (`Pair::source_text_cast`): a length, or none, may cut it on the source.
        let text_length = match &c.to {
            DataType::VarChar { length, .. } | DataType::String { length } => Some(*length),
            DataType::Text => Some(None),
            _ => None,
        };
        if let Some(length) = text_length {
            if let Err(m) = self.tr.pair.source_text_cast(length) {
                return self.tr.declined(m);
            }
        }
        // A type in the source engine's own spelling is read by the source's facts and written
        // as the common type of what it is (`engine_cast_type`).
        let own = engine_type(&c.to).map(|(name, sizes)| self.engine_cast_type(name, sizes, &from));
        let to = match &own {
            Some(t) => t.clone(),
            None => source_type(&c.to),
        };
        // A common type the source spells as another of its own (`Pair::common_cast`).
        if let (None, Some(t)) = (&own, &to) {
            if let Err(m) = self.tr.pair.common_cast(t) {
                return self.tr.declined(m);
            }
        }
        if own.is_none() && matches!(to, Some(NType::Text { .. })) && is_text_source(&from) {
            // Already text on the source (a target temporal as ISO text): no cast, and the
            // operand stays, as the target still holds the column's own type.
            return Ok((this, from));
        }
        if let Some(int) = to.as_ref().filter(|t| matches!(t, NType::Int { .. })) {
            // Exact for canonical integer text, the target's failure otherwise (see "Text to
            // integer"). A type in the source's own spelling is written as its common type.
            let int_written = match own {
                Some(_) => written_type(int),
                None => Some(c.to.clone()),
            };
            if let (Some(check), Some(int_written)) =
                (self.tr.pair.checked_text_to_int(&from, int), int_written)
            {
                if let Some(e) = self
                    .tr
                    .text_to_integer(&check, this.clone(), int, int_written)?
                {
                    return Ok((e, both(int.clone())));
                }
            }
        }
        // A length the source names, which its cast does not keep (`Pair::source_text_cast`),
        // is not written: the target's own cast to text is (`Rewrite::CastDst`), which holds
        // the whole text, where a length may cut it on the target.
        let sized = matches!(text_length, Some(Some(_)));
        // A narrowing cast of an integer whose overflow may differ, with the pair's own reason.
        if let Some(to) = &to {
            if self
                .tr
                .pair
                .declines_for_overflow(&self.tr.pair.cast(&from, to))
            {
                return self.tr.declined(self.tr.pair.overflow_message());
            }
        }
        let written = to.and_then(|to| match (self.tr.pair.cast(&from, &to), &own) {
            (v, _) if !v.agrees() => None,
            (_, Some(_)) => written_type(&to).map(|t| (t, to)),
            (Verdict::Rewrite(Rewrite::CastDst(t)), None) if sized => {
                written_type(&t).map(|w| (w, to))
            }
            (_, None) => Some((c.to.clone(), to)),
        });
        let Some((written, to)) = written else {
            return self.tr.decline(format_args!(
                "CAST of {:?} to {:?} (conversions differ)",
                class(&from),
                c.to
            ));
        };
        Ok((cast(this, written), both(to)))
    }

    /// The neutral type of a `CAST` target the source names in its own spelling
    /// (`engine_type`): one of the source's `types`, by its `column_type`, without a
    /// size; a text only with a size that holds the text of `from` whole (an integer's at most
    /// 20 characters, a date's 10), as an unsized or short text may cut it on the source.
    /// `None` for any other.
    pub(super) fn engine_cast_type(
        &self,
        name: &str,
        sizes: &[u32],
        from: &Operand,
    ) -> Option<NType> {
        let source = self.tr.pair.from;
        let known = source.types.iter().find(|t| t.eq_ignore_ascii_case(name))?;
        let ty = (source.column_type)(known);
        if !matches!(ty, NType::Text { .. }) {
            return sizes.is_empty().then_some(ty);
        }
        let ([size], NType::Text { fixed: false, .. }) = (sizes, &ty) else {
            return None;
        };
        let longest = if source_is(from, |n| matches!(n, NType::Int { .. })) {
            20
        } else if source_is(from, |n| *n == NType::Date) {
            10
        } else {
            return None;
        };
        (*size >= longest).then_some(ty)
    }

    pub(super) fn count(&self, c: CountFunc, clause: Clause) -> Result<(Expression, Operand)> {
        if c.filter.is_some() || c.ignore_nulls.is_some() {
            return self.tr.decline("count with FILTER or IGNORE NULLS");
        }
        let this = match (c.star, c.this) {
            (true, None) if !c.distinct => None,
            (false, Some(this)) => {
                let (this, op) = self.expr(this, clause)?;
                let f = if c.distinct {
                    FnId::CountDistinct
                } else {
                    FnId::Count
                };
                let counted = self
                    .tr
                    .pair
                    .function(f, std::slice::from_ref(&op), None)
                    .agrees();
                if !counted {
                    return self.tr.decline(format_args!("count of {:?}", class(&op)));
                }
                Some(this)
            }
            _ => return self.tr.decline("count form"),
        };
        // Typed by the engines' facts where the target's is narrower (`Pair::narrower_result`).
        let f = if c.distinct {
            FnId::CountDistinct
        } else {
            FnId::Count
        };
        let result = match self.tr.pair.narrower_result(f) {
            Some(t) => Operand::Typed(t),
            None => both(int(64)),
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
            result,
        ))
    }

    /// A date part `f` (`year`, `month`, `day`, named `what`) of the date `this`, `node` its
    /// node, as the pair's rule says (`Pair::function`): an integer, cast to the source's
    /// where the target gives a decimal (`Rewrite::CastResult`), typed by the engines' facts
    /// where the target's integer is narrower (`Pair::narrower_result`).
    pub(super) fn date_part(
        &self,
        this: Expression,
        clause: Clause,
        f: FnId,
        what: &str,
        node: fn(Box<UnaryFunc>) -> Expression,
    ) -> Result<(Expression, Operand)> {
        let part = node(unary(self.date(this, clause, what)?));
        match self.tr.pair.function(f, &[both(NType::Date)], None) {
            Verdict::Rewrite(Rewrite::CastResult(to)) => match data_type(&to) {
                Some(t) => Ok((cast(part, t), both(to))),
                None => self.tr.decline(format_args!("{what} (no cast to {to:?})")),
            },
            Verdict::Agrees => match self.tr.pair.narrower_result(f) {
                Some(t) => Ok((part, Operand::Typed(t))),
                None => Ok((part, both(int(64)))),
            },
            Verdict::Declines(m) => self.tr.declined(m.into_owned()),
            Verdict::Rewrite(_) => self.tr.decline(format_args!("{what}")),
        }
    }

    /// The argument of `sum`, `avg`, `min` or `max` (`f`, named `what` in messages), which
    /// both engines must compute alike (`Pair::function`).
    pub(super) fn aggregate(
        &self,
        a: AggFunc,
        clause: Clause,
        f: FnId,
        what: &str,
    ) -> Result<(Expression, Operand)> {
        if !plain_agg(&a) {
            return self
                .tr
                .decline(format_args!("{what} with DISTINCT, FILTER or ORDER BY"));
        }
        let pair = self.tr.pair;
        let ok = |op: &Operand| pair.function(f, std::slice::from_ref(op), None).agrees();
        self.arg(a.this, clause, what, ok)
    }

    /// `sum(a)`, `over` applied to its `SUM` (a window's), cast to the type the pair's rule
    /// says (`Rewrite::CastResult`: the source sums integers into a `HUGEINT`, the target fails
    /// past `BIGINT`) and typed so on both engines.
    pub(super) fn sum(
        &self,
        a: AggFunc,
        clause: Clause,
        over: impl FnOnce(Expression) -> Expression,
    ) -> Result<(Expression, Operand)> {
        let (this, op) = self.aggregate(a, clause, FnId::Sum, "sum")?;
        let sum = over(Expression::Sum(Box::new(agg(this))));
        let verdict = self
            .tr
            .pair
            .function(FnId::Sum, std::slice::from_ref(&op), None);
        match verdict {
            Verdict::Rewrite(Rewrite::CastResult(to)) => match data_type(&to) {
                Some(t) => Ok((cast(sum, t), both(to))),
                None => self
                    .tr
                    .decline(format_args!("sum of {:?} (no cast to {to:?})", class(&op))),
            },
            _ => Ok((sum, op)),
        }
    }

    /// `avg(a)`, `over` applied to each aggregate (a window's), as the pair's rule says: as
    /// written where both engines average alike, else as the source averages
    /// (`Rewrite::SumOverCount`: the sum as a `DOUBLE` over the count as a `DOUBLE`).
    pub(super) fn avg(
        &self,
        a: AggFunc,
        clause: Clause,
        over: impl Fn(Expression) -> Expression,
    ) -> Result<(Expression, Operand)> {
        let (this, op) = self.aggregate(a, clause, FnId::Avg, "avg")?;
        match average(self.tr.pair, &op) {
            Some(Average::SumOverCount) => {
                let sum = cast(
                    over(Expression::Sum(Box::new(agg(this.clone())))),
                    double_type(),
                );
                let count = cast(over(count_of(this)), double_type());
                Ok((
                    paren(Expression::Div(Box::new(BinaryOp::new(sum, count)))),
                    both(FLOAT64),
                ))
            }
            Some(Average::AsWritten(result)) => {
                Ok((over(Expression::Avg(Box::new(agg(this)))), result))
            }
            None => self.tr.decline(format_args!("avg of {:?}", class(&op))),
        }
    }

    /// A date part (`'year'`, …): a string literal, checked by the pair's spelling.
    pub(super) fn unit_literal(&self, e: Expression) -> Result<Expression> {
        match &e {
            Expression::Literal(l) if matches!(l.as_ref(), Literal::String(_)) => Ok(e),
            _ => self.tr.decline("date part other than a string literal"),
        }
    }

    /// `f` of a unit (`unit`, a string literal) and `dates` dates, as the pair's function facts
    /// say (`Pair::function`): both engines have a verified fact for it and give the unit a
    /// verified meaning. Each date is a date on the target and the same date on the source (a
    /// date or its midnight: `date`), so it is passed as a date on both.
    fn date_function(&self, f: FnId, dates: usize, unit: &Expression) -> Result<()> {
        let unit = match unit {
            Expression::Literal(l) => match l.as_ref() {
                Literal::String(u) => u.to_ascii_lowercase(),
                _ => return self.tr.decline("date part other than a string literal"),
            },
            _ => return self.tr.decline("date part other than a string literal"),
        };
        let args = vec![both(NType::Date); dates];
        match self.tr.pair.function(f, &args, Some(&unit)) {
            Verdict::Agrees => Ok(()),
            Verdict::Declines(m) => self.tr.declined(m.into_owned()),
            Verdict::Rewrite(_) => self.tr.decline(format_args!(
                "function {f:?} (a rewrite the walker does not write)"
            )),
        }
    }

    /// A call polyglot reads as a plain function, found by the source's names for it
    /// (`Translator::function_id`): `regexp_matches`, `date_trunc`, `date_diff`. One the
    /// walker reads as a typed node is that node already (`calls.rs`).
    pub(super) fn function(
        &self,
        f: polyglot_sql::expressions::Function,
        clause: Clause,
    ) -> Result<(Expression, Operand)> {
        let name = self.tr.key(&f.name);
        if f.quoted || !f.qualified_name.is_empty() || f.distinct || f.no_parens {
            return self.tr.decline(format_args!("function {name}"));
        }
        let pair = self.tr.pair;
        let id = self.tr.function_id(&f.name);
        let count = f.args.len();
        if id == Some(FnId::RegexpMatch) && matches!(count, 2 | 3) {
            return self.regexp_matches(f, clause, &name);
        }
        if id == Some(FnId::Concat) && count >= 1 {
            return self.concat(f.args, clause, &name);
        }
        let mut args = f.args.into_iter();
        let mut next = || args.next().expect("argument count checked");
        let (args, op) = match (id, count) {
            (Some(FnId::DateTrunc), 2) => {
                let unit = self.unit_literal(next())?;
                let d = self.date(next(), clause, "date_trunc")?;
                self.date_function(FnId::DateTrunc, 1, &unit)?;
                // The source's timestamp at midnight, the target's date: the same value.
                let midnight = Operand::Typed(Typed {
                    src: pair.from.temporal.date_trunc.clone(),
                    dst: pair.to.temporal.date_trunc.clone(),
                    cast_dst: None,
                });
                (vec![unit, d], midnight)
            }
            (Some(FnId::DateDiff), 3) => {
                let unit = self.unit_literal(next())?;
                let a = self.date(next(), clause, "date_diff")?;
                let b = self.date(next(), clause, "date_diff")?;
                self.date_function(FnId::DateDiff, 2, &unit)?;
                (vec![unit, a, b], both(int(64)))
            }
            _ => {
                return self.tr.decline(format_args!(
                    "function {name} (no verified {} mapping)",
                    self.tr.to_name()
                ))
            }
        };
        // The source's call, kept with its arguments as walked (named by the source's case
        // rule, as the walker reads it). What the walker never checks (comments, an `ON ERROR`
        // behaviour, bracket syntax, the reader's tag, the span and inferred type) is dropped,
        // as a call the walker builds anew has none of it.
        Ok((
            Expression::Function(Box::new(polyglot_sql::expressions::Function {
                name,
                args,
                on_error: None,
                source_dialect: None,
                trailing_comments: Vec::new(),
                use_bracket_syntax: false,
                span: None,
                inferred_type: None,
                ..f
            })),
            op,
        ))
    }
}

impl Scope<'_, '_> {
    /// `left / right` of the operands `l` and `r` (`positive`: `right` is a positive integer
    /// literal), as the pair's rule says ([`quotient`]): both operands cast where the target
    /// divides them otherwise (`Rewrite::CastDst`: integers as the source divides them).
    fn divided(
        &self,
        left: Expression,
        l: &Operand,
        right: Expression,
        r: &Operand,
        positive: bool,
    ) -> Result<(Expression, Operand)> {
        let result = match quotient(self.tr.pair, l, r, positive) {
            Ok(result) => result,
            Err(message) => return self.tr.declined(message),
        };
        let (left, right) = match self.tr.pair.arithmetic(ArithOp::Div, l, r, positive) {
            Verdict::Rewrite(Rewrite::CastDst(t)) => match data_type(&t) {
                Some(t) => (cast(left, t.clone()), cast(right, t)),
                None => {
                    return self.tr.decline(format_args!(
                        "/ of {:?} and {:?} (no cast to {t:?})",
                        class(l),
                        class(r)
                    ))
                }
            },
            _ => (left, right),
        };
        Ok((
            Expression::Div(Box::new(BinaryOp::new(left, right))),
            result,
        ))
    }
}

impl Scope<'_, '_> {
    /// `x` of an output column `CAST(x AS DECIMAL…)`, or `round(CAST(x AS DECIMAL(p, s)), k)`
    /// with an integer literal `k` of at least `s` (which leaves the value and type as they
    /// are; the source's `round`, `FnId::Round`); None for anything else. A `DECIMAL` without
    /// a width is the source's (`EngineSemantics::column_type`).
    fn decimal_output(&self, e: &Expression) -> Option<Expression> {
        let round = |name: &str| {
            let k = self.tr.key(name);
            self.tr
                .pair
                .from
                .functions
                .iter()
                .any(|f| f.id == FnId::Round && f.names.iter().any(|n| *n == k))
        };
        let (c, digits) = match unparen(e) {
            Expression::Cast(c) => (c, None),
            Expression::Function(f)
                if round(&f.name)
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
        let scale = match &c.to {
            DataType::Decimal {
                precision: None,
                scale: None,
            } => match (self.tr.pair.from.column_type)("DECIMAL") {
                NType::Decimal { scale, .. } => u32::from(scale?),
                _ => return None,
            },
            DataType::Decimal {
                precision: Some(_),
                scale,
            } => scale.unwrap_or(0),
            _ => return None,
        };
        if digits.is_some_and(|k| k < scale) {
            return None;
        }
        Some(c.this.clone())
    }
}

/// The operand `l / r` gives (`positive`: `r` is a positive integer literal), as the pair's
/// rule says (`Pair::arithmetic`): a quotient the target computes once both operands are cast
/// (`Rewrite::CastDst`, written by the walker), or as written, of the type the
/// source's integer division gives; else the message declining it (the legacy text where the
/// zero's sign differs, the rule's where it does not: a zero divisor, say).
pub(super) fn quotient(
    pair: &Pair,
    l: &Operand,
    r: &Operand,
    positive: bool,
) -> std::result::Result<Operand, String> {
    let int = |op: &Operand| source_is(op, |n| matches!(n, NType::Int { .. }));
    match pair.arithmetic(ArithOp::Div, l, r, positive) {
        Verdict::Rewrite(Rewrite::CastDst(t)) => Ok(both(t)),
        Verdict::Agrees if !(int(l) && int(r)) => Ok(both(FLOAT64)),
        Verdict::Agrees => match pair.from.numeric.int_div {
            IntDivision::ToDouble => Ok(both(FLOAT64)),
            IntDivision::Truncating => pair
                .unify(&[l.clone(), r.clone()])
                .ok_or_else(|| pair.divide_message()),
            _ => Err(pair.divide_message()),
        },
        Verdict::Declines(m)
            if (int(l) && positive)
                || pair.from.numeric.signed_zero == pair.to.numeric.signed_zero =>
        {
            Err(m.into_owned())
        }
        _ => Err(pair.divide_message()),
    }
}

/// How `avg` translates (see [`average`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Average {
    /// As written: both engines average alike, giving this operand.
    AsWritten(Operand),
    /// As the source averages: its sum over its count, each a `DOUBLE`.
    SumOverCount,
}

/// How `avg` of `op` translates, as the pair's rule says (`Pair::function`); `None` where it
/// is declined (an unverified average never translates).
pub(super) fn average(pair: &Pair, op: &Operand) -> Option<Average> {
    match pair.function(FnId::Avg, std::slice::from_ref(op), None) {
        Verdict::Rewrite(Rewrite::SumOverCount) => Some(Average::SumOverCount),
        Verdict::Agrees => result_of(pair, FnId::Avg, op).map(Average::AsWritten),
        _ => None,
    }
}

/// The operand a call of `f` on `arg` gives, from both engines' facts.
fn result_of(pair: &Pair, f: FnId, arg: &Operand) -> Option<Operand> {
    let result = |s: &'static EngineSemantics| {
        s.functions
            .iter()
            .find(|x| x.id == f)
            .map(|x| x.result.clone())
    };
    match (result(pair.from)?, result(pair.to)?) {
        (FnResult::Type(src), FnResult::Type(dst)) => Some(Operand::Typed(Typed {
            src,
            dst,
            cast_dst: None,
        })),
        (FnResult::Argument, FnResult::Argument) => Some(arg.clone()),
        _ => None,
    }
}

/// Whether `op` is text on both engines.
pub(super) fn is_text(op: &Operand) -> bool {
    let text = |n: &NType| matches!(n, NType::Text { fixed: false, .. });
    matches!(op, Operand::Typed(t) if text(&t.src) && text(&t.dst))
}

/// Whether `op` is text on the source (unpadded): text, or a target temporal the view gives
/// as text.
pub(super) fn is_text_source(op: &Operand) -> bool {
    source_is(op, |n| matches!(n, NType::Text { fixed: false, .. }))
}

/// The neutral type of a `CAST`'s target type, for the types whose casts the pair's rules
/// judge (`VARCHAR`, `SMALLINT`, `INTEGER`, `BIGINT`, `DOUBLE`, `DATE`); `None` for any other.
pub(super) fn source_type(t: &DataType) -> Option<NType> {
    Some(match t {
        DataType::VarChar { .. } | DataType::Text | DataType::String { .. } => text(),
        DataType::SmallInt { .. } => int(16),
        DataType::Int { .. } => int(32),
        DataType::BigInt { .. } => int(64),
        DataType::Double { .. } => FLOAT64,
        DataType::Date => NType::Date,
        _ => return None,
    })
}

/// The common type a `CAST` to `t` is written with where the source named it in its own
/// spelling: those of [`data_type`], unbounded text and a date.
pub(super) fn written_type(t: &NType) -> Option<DataType> {
    match t {
        NType::Text { fixed: false, .. } => Some(DataType::VarChar {
            length: None,
            parenthesized_length: false,
        }),
        NType::Date => Some(DataType::Date),
        t => data_type(t),
    }
}

/// The type a result is cast to (`Rewrite::CastResult`), as written: the signed integers of
/// 16 to 64 bits and a 64-bit float.
pub(super) fn data_type(t: &NType) -> Option<DataType> {
    Some(match t {
        NType::Int {
            bits: 16,
            signed: true,
        } => DataType::SmallInt { length: None },
        NType::Int {
            bits: 32,
            signed: true,
        } => DataType::Int {
            length: None,
            integer_spelling: true,
        },
        NType::Int {
            bits: 64,
            signed: true,
        } => DataType::BigInt { length: None },
        NType::Float { bits: 64 } => double_type(),
        _ => return None,
    })
}
