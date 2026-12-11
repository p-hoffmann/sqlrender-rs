//! SQLite and SQLite extended (one profile, told apart by `ctx.target`).
//!
//! Both targets are what DatabaseConnector connects to through RSQLite, which loads SQLite's
//! extension functions (`LOG` as the natural log, `VARIANCE`, `STDEV`, …) on every connection.
//! `sqlite extended` differs in its data, not its functions: RSQLite's `extended_types`, which
//! stores a date as days since 1970-01-01.
//!
//! **Dates (`sqlite` only).** SQLite has no date type. For `sqlite`, DatabaseConnector stores a
//! date as the number of seconds since 1970-01-01 (`REAL`) and converts it back on reading, and
//! every SqlRender date rule below reads and writes that representation through SQLite's
//! `'unixepoch'` modifier:
//!
//! | T-SQL | SQLite |
//! |---|---|
//! | `DATEADD(day, n, d)` (also `second` … `year`) | `CAST(STRFTIME('%s', DATETIME(d, 'unixepoch', (n)\|\|' days')) AS REAL)` |
//! | `DATEDIFF(day, s, e)` | `(JULIANDAY(e, 'unixepoch') - JULIANDAY(s, 'unixepoch'))` |
//! | `DATEDIFF(year, s, e)` | `(STRFTIME('%Y', e, 'unixepoch') - STRFTIME('%Y', s, 'unixepoch'))` |
//! | `DATEDIFF(month, s, e)` | year × 12 + month difference, minus one if `e`'s day is before `s`'s |
//! | `DATEDIFF(hour \| minute \| second, s, e)` | the difference of `STRFTIME('%s', …)` of both, truncated to the unit |
//! | `CAST(x AS DATE)`, `CONVERT(DATE, x)` | `x` read as `YYYYMMDD` text: `CAST(STRFTIME('%s', SUBSTR(CAST(x AS TEXT), 1, 4) \|\| '-' \|\| …) AS REAL)` |
//! | `YEAR(d)`, `DATEPART(year, d)` (also month, day) | `CAST(STRFTIME('%Y', d, 'unixepoch') AS INT)` |
//! | `DATEFROMPARTS(y, m, d)`, `DATETIMEFROMPARTS(…)` | `STRFTIME('%s', <zero-padded 'YYYY-MM-DD[ hh:mm:ss.fff]'>)` |
//! | `EOMONTH(d)` | `STRFTIME('%s', DATETIME(d, 'unixepoch', 'start of month', '+1 month', '-1 day'))` |
//! | `GETDATE()` | `STRFTIME('%s','now')` |
//! | `CONVERT(VARCHAR, d, 112)` | `CAST(STRFTIME('%Y%m%d', d) AS REAL)` |
//! | `CONVERT(type, d, <other style>)`, other date parts | as written (SqlRender has no rule; it fails when run; see `date_guard`) |
//! | `DATETIME`, `DATETIME2` | `REAL` |
//!
//! A `'YYYYMMDD'` string literal where SqlRender's rules would read it with `'unixepoch'` is
//! converted first (`JULIANDAY('20000101', 'unixepoch')` → the `CAST … AS DATE` form;
//! `STRFTIME('%Y', '20000101', 'unixepoch')` → `CAST(SUBSTR('20000101', 1, 4) AS REAL)`, also
//! `%m`, `%d`), as SqlRender does.
//!
//! As in SqlRender, a date written as a string literal (`INSERT … VALUES ('2020-01-01')`) is
//! left as text, which the rules above read as `NULL`: dates are expected to be loaded as
//! seconds, as DatabaseConnector does.
//!
//! SqlRender has no date rules for `sqlite extended`, and seconds since 1970 are not how its
//! dates are stored, so there T-SQL date syntax (`DATEADD`, `DATEDIFF`, `YEAR`, `CAST(… AS
//! DATE)`, `DATETIME` columns, …) is left as written and fails when run rather than giving
//! wrong results.
//!
//! **Functions.** `ISNULL` → `COALESCE` (and `COALESCE` stays `COALESCE`, which polyglot's T-SQL
//! pass would turn into `ISNULL`), `IIF` → `CASE`, `ROUND(a, b)` → `ROUND(CAST(a AS
//! REAL), b)`, `NEWID()` → `RANDOM()`, `CEILING` → `CEIL`, `VAR` → `VARIANCE` and `COUNT_BIG`
//! → `COUNT` (both keep `DISTINCT`), `STDEV` stays, `SQUARE(a)` → `((a) * (a))`,
//! `CONCAT(a, b, …)` → `a || b || …`, `LOG(a, b)` →
//! `(LOG(a)/LOG(b))`, `LOG(a)` stays (natural log in T-SQL and RSQLite), `ISNUMERIC(a)` → SqlRender's `TRIM(…, '0.')` comparison; polyglot turns
//! `TRY_CAST` into `CAST` and `STRING_AGG` into `GROUP_CONCAT`.
//!
//! **sqlite vs sqlite extended.** Besides the date rules, SqlRender's rules for the two differ
//! in three places, followed here:
//! - `RAND()` is `RANDOM()` scaled to [0, 1] on `sqlite`, plain `RANDOM()` on `sqlite extended`;
//! - `LEFT` / `RIGHT` cast their string to `TEXT` on `sqlite` only;
//! - dbplyr's `...1` / `...y` names become `xxx1` / `xxxy` on `sqlite` only (see
//!   `tsql::dbplyr_aliases`); on `sqlite extended` they stay and do not parse.
//!
//! **Tables.** A temp table `#t` is `temp.t` where it is used and `CREATE TEMP TABLE t` where
//! it is created; `#t.c` is `t.c`. `[WITH …] SELECT … INTO t …` is `CREATE [TEMP] TABLE t AS
//! …` in SqlRender's layout (`AS`, `SELECT`, the select list and `FROM` on lines of their own),
//! followed by `ANALYZE t` for a temp table (see `expand`). `CREATE INDEX i ON s.t` and `DROP
//! INDEX i ON s.t` lose the schema and table (SQLite names an index's schema on the index);
//! `TRUNCATE TABLE t` → `DELETE FROM t`; `ALTER TABLE t ALTER COLUMN c BIGINT` → `SELECT 0`
//! (SQLite columns have no fixed type); `ALTER TABLE t ADD a …, b …` is one statement per
//! column (see `expand`), with `COLUMN` where it is written. `(VALUES …) AS x(a, b)`, which
//! SQLite cannot alias, becomes `(SELECT NULL AS a, NULL AS b WHERE (0 = 1) UNION ALL VALUES …)
//! AS values_table`. Parenthesised operands of a set operation, which SQLite does not allow,
//! lose their parentheses. Types: `VARCHAR[(n)]` → `TEXT`, `FLOAT` → `REAL`, `INT` stays `INT`
//! (polyglot writes `INTEGER`, which on a primary key makes the column a rowid alias).

use super::build::{
    add, cast, date_part_word, div, mul, named_type, number, paren, pin_to_target, real, string,
    string_value, sub, target_func,
};
use super::concat::concatenation;
use super::functions::{case, round_cast_type};
use super::temp_tables::is_temp;
use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use crate::tokenize::tokenize_sql;
use polyglot_sql::expressions::{
    Alias, AlterColumnAction, AlterTableAction, BinaryOp, Command, CreateTable, DataType, Function,
    Identifier, Literal, Select, Subquery, TableRef, UnaryOp, Union, Var, Where,
};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{Dialect, DialectType, Expression};

/// Table property marking a `CREATE TABLE` made from `SELECT … INTO` (written in SqlRender's
/// layout by [`statements`], which removes it).
pub(super) const FROM_SELECT_INTO: &str = "ohdsi:select-into";

/// SqlRender's alias for a `VALUES` derived table.
const VALUES_TABLE: &str = "values_table";

fn extended(ctx: &TransformCtx) -> bool {
    ctx.target == TargetDialect::SqliteExtended
}

// ---------------------------------------------------------------------------------------------
// Source side

/// Before `statements::rewrite`: `[WITH …] SELECT … INTO t` as `CREATE TABLE t AS …`, marked
/// for SqlRender's layout.
pub(crate) fn select_into(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let was_create = matches!(e, Expression::CreateTable(_));
    Ok(match super::statements::into_as_create_table(e) {
        Expression::CreateTable(mut c) if !was_create => {
            c.with_properties
                .push((FROM_SELECT_INTO.to_string(), String::new()));
            Expression::CreateTable(c)
        }
        other => other,
    })
}

/// Before `temp_tables::rewrite`: a temp table that is used (not created) is in the `temp`
/// schema. Created tables, index tables and column qualifiers only lose their `#`.
pub(crate) fn temp_tables(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let temp = |t: &mut TableRef| {
        if is_temp(&t.name) && t.schema.is_none() && t.catalog.is_none() {
            t.schema = Some(Identifier::new("temp"));
        }
    };
    transform_all(e, &|n| {
        Ok(match n {
            Expression::Table(mut t) => {
                temp(&mut t);
                Expression::Table(t)
            }
            Expression::Select(mut s) => {
                // The `INTO` target is created, not used.
                if let Some(Expression::Table(t)) = s.into.as_mut().map(|i| &mut i.this) {
                    if is_temp(&t.name) && t.schema.as_ref().is_some_and(|s| s.name == "temp") {
                        t.schema = None;
                    }
                }
                Expression::Select(s)
            }
            Expression::DropTable(mut d) => {
                d.names.iter_mut().for_each(temp);
                Expression::DropTable(d)
            }
            Expression::Insert(mut i) => {
                temp(&mut i.table);
                Expression::Insert(i)
            }
            Expression::Update(mut u) => {
                temp(&mut u.table);
                Expression::Update(u)
            }
            Expression::Delete(mut d) => {
                temp(&mut d.table);
                Expression::Delete(d)
            }
            Expression::Truncate(mut t) => {
                temp(&mut t.table);
                Expression::Truncate(t)
            }
            Expression::AlterTable(mut a) => {
                temp(&mut a.name);
                Expression::AlterTable(a)
            }
            Expression::Analyze(mut a) => {
                if let Some(Expression::Table(t)) = a.this.as_deref_mut() {
                    temp(t);
                }
                Expression::Analyze(a)
            }
            other => other,
        })
    })
}

/// The SQLite rules on the T-SQL tree (see the module docs).
pub(crate) fn rewrite(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let f = Fns(ctx);
    let dates = f.dates();
    transform_all(e, &|n| {
        Ok(match n {
            Expression::Function(func) => f.function(*func),
            Expression::Year(u) if dates => f.date_part("%Y", u.this),
            Expression::Month(u) if dates => f.date_part("%m", u.this),
            Expression::Day(u) if dates => f.date_part("%d", u.this),
            Expression::Cast(c) if dates && c.to == DataType::Date => f.date_from_text(c.this),
            Expression::Cast(mut c) => {
                f.column_type(&mut c.to);
                Expression::Cast(c)
            }
            Expression::TryCast(mut c) => {
                f.column_type(&mut c.to);
                Expression::TryCast(c)
            }
            Expression::IfFunc(i) => case(i.condition, i.true_value, i.false_value),
            // polyglot's T-SQL pass would turn a two-argument `COALESCE` (also `IFNULL`) into
            // `ISNULL`, which SQLite cannot call: `IFNULL` as written, anything else `COALESCE`.
            Expression::Coalesce(c) => {
                let ifnull = c
                    .original_name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case("IFNULL"));
                f.call(if ifnull { "IFNULL" } else { "COALESCE" }, c.expressions)
            }
            Expression::Rand(_) if extended(ctx) => f.call("RANDOM", vec![]),
            // `RANDOM()` is a 64-bit integer; scaled to [0, 1] as T-SQL's `RAND()`.
            Expression::Rand(_) => paren(div(
                paren(add(
                    f.call("RANDOM", vec![]),
                    big_number("9223372036854775808"),
                )),
                big_number("18446744073709551615"),
            )),
            Expression::Ceil(c) if c.decimals.is_none() && c.to.is_none() => {
                f.call("CEIL", vec![c.this])
            }
            // T-SQL's one-argument `LOG` is the natural log, as is the `LOG` of the extension
            // functions RSQLite loads on both targets: left as written, as SqlRender does.
            Expression::Ln(l) => f.call("LOG", vec![l.this]),
            Expression::Log(l) => match l.base {
                Some(base) => paren(div(f.call("LOG", vec![l.this]), f.call("LOG", vec![base]))),
                None => f.call("LOG", vec![l.this]),
            },
            Expression::Union(mut u) => {
                unwrap_operand(&mut u.left);
                unwrap_operand(&mut u.right);
                Expression::Union(u)
            }
            Expression::Intersect(mut u) => {
                unwrap_operand(&mut u.left);
                unwrap_operand(&mut u.right);
                Expression::Intersect(u)
            }
            Expression::Except(mut u) => {
                unwrap_operand(&mut u.left);
                unwrap_operand(&mut u.right);
                Expression::Except(u)
            }
            Expression::Select(s) => values_tables(*s, ctx),
            Expression::CreateTable(mut c) => {
                for col in &mut c.columns {
                    f.column_type(&mut col.data_type);
                }
                Expression::CreateTable(c)
            }
            Expression::AlterTable(mut a) => {
                for action in &mut a.actions {
                    if let AlterTableAction::AddColumn { column, .. } = action {
                        f.column_type(&mut column.data_type);
                    }
                }
                Expression::AlterTable(a)
            }
            other => other,
        })
    })
}

/// `DATETIME` / `DATETIME2` → `REAL` (seconds since 1970, see the module docs; `sqlite` only);
/// `[N]VARCHAR(MAX)` (polyglot's `Text`, which its T-SQL normalisation turns back into
/// `VARCHAR(MAX)`) → `TEXT` also in a `TRY_CAST`, which `types::rewrite` does not see.
fn datetime_as_real(t: &mut DataType, dates: bool) {
    match t {
        DataType::Custom { name }
            if dates
                && (name.eq_ignore_ascii_case("DATETIME")
                    || name.eq_ignore_ascii_case("DATETIME2")) =>
        {
            *t = real()
        }
        DataType::Timestamp {
            timezone: false, ..
        } if dates => *t = real(),
        t if super::types::is_varchar_max(t) => *t = named_type("TEXT"),
        _ => {}
    }
}

fn big_number(digits: &str) -> Expression {
    Expression::Literal(Box::new(Literal::Number(digits.to_string())))
}

/// A parenthesised operand of a set operation, which SQLite does not allow, unwrapped where
/// that keeps its meaning (a plain `SELECT` without `ORDER BY`, `TOP`, …).
fn unwrap_operand(e: &mut Expression) {
    let inner = match e {
        Expression::Subquery(s) if is_bare_subquery(s) && is_plain_select(&s.this) => &mut s.this,
        Expression::Paren(p) if is_plain_select(&p.this) => &mut p.this,
        _ => return,
    };
    *e = std::mem::replace(inner, Expression::null());
}

fn is_bare_subquery(s: &Subquery) -> bool {
    s.alias.is_none()
        && s.column_aliases.is_empty()
        && s.order_by.is_none()
        && s.limit.is_none()
        && s.offset.is_none()
        && !s.lateral
}

fn is_plain_select(e: &Expression) -> bool {
    matches!(e, Expression::Select(s)
        if s.order_by.is_none() && s.limit.is_none() && s.offset.is_none() && s.top.is_none()
            && s.fetch.is_none() && s.with.is_none() && s.into.is_none())
}

/// `(VALUES …) AS x(a, b)` in `s`'s `FROM` → `(SELECT NULL AS a, NULL AS b WHERE (0 = 1) UNION
/// ALL VALUES …) AS values_table`, and `x.a` in `s` → `values_table.a`. On Redshift, which has
/// no `VALUES` table either, each row is a `SELECT` of its own: `… UNION ALL SELECT 'A', 1.0
/// UNION ALL SELECT 'B', 2.0`.
pub(super) fn values_tables(mut s: Select, ctx: &TransformCtx) -> Expression {
    let mut renamed = Vec::new();
    let items = s
        .from
        .iter_mut()
        .flat_map(|f| f.expressions.iter_mut())
        .chain(s.joins.iter_mut().map(|j| &mut j.this));
    for item in items {
        let Expression::Subquery(sub) = item else {
            continue;
        };
        if !matches!(sub.this, Expression::Values(_)) || sub.column_aliases.is_empty() {
            continue;
        }
        let mut head = Select::new();
        head.expressions = sub
            .column_aliases
            .drain(..)
            .map(|c| {
                Expression::Alias(Box::new(Alias {
                    alias_explicit_as: true,
                    ..Alias::new(Expression::null(), c)
                }))
            })
            .collect();
        head.where_clause = Some(Where {
            this: paren(Expression::Eq(Box::new(BinaryOp::new(
                number(0),
                number(1),
            )))),
        });
        let values = std::mem::replace(&mut sub.this, Expression::null());
        let rows = match values {
            Expression::Values(v) if ctx.target == TargetDialect::Redshift => v
                .expressions
                .into_iter()
                .map(|row| {
                    let mut one = Select::new();
                    one.expressions = row.expressions;
                    Expression::Select(Box::new(one))
                })
                .collect(),
            other => vec![other],
        };
        sub.this = rows
            .into_iter()
            .fold(Expression::Select(Box::new(head)), union_all);
        if let Some(old) = sub.alias.replace(Identifier::new(VALUES_TABLE)) {
            renamed.push(old.name);
        }
        sub.alias_explicit_as = true;
    }
    let s = Expression::Select(Box::new(s));
    if renamed.is_empty() {
        return s;
    }
    transform_all(s.clone(), &|n| match n {
        Expression::Column(mut c) => {
            if let Some(t) = c.table.as_mut() {
                if !t.quoted && renamed.iter().any(|r| r.eq_ignore_ascii_case(&t.name)) {
                    *t = Identifier::new(VALUES_TABLE);
                }
            }
            Ok(Expression::Column(c))
        }
        other => Ok(other),
    })
    .unwrap_or(s)
}

/// `left UNION ALL right`.
fn union_all(left: Expression, right: Expression) -> Expression {
    Expression::Union(Box::new(Union {
        left,
        right,
        all: true,
        distinct: false,
        with: None,
        order_by: None,
        limit: None,
        offset: None,
        distribute_by: None,
        sort_by: None,
        cluster_by: None,
        by_name: false,
        side: None,
        kind: None,
        corresponding: false,
        strict: false,
        on_columns: Vec::new(),
    }))
}

/// The function rules, with the target's spelling.
#[derive(Clone, Copy)]
struct Fns<'a>(&'a TransformCtx);

impl Fns<'_> {
    /// Whether the date rules apply: on `sqlite` only. SqlRender has none for `sqlite extended`,
    /// whose dates (RSQLite's extended types) are not seconds since 1970; T-SQL date syntax is
    /// left as written there and fails loudly.
    fn dates(self) -> bool {
        !extended(self.0)
    }

    fn column_type(self, t: &mut DataType) {
        datetime_as_real(t, self.dates());
    }

    fn call(self, name: &str, args: Vec<Expression>) -> Expression {
        target_func(self.0.target, name, args)
    }

    fn function(self, mut f: Function) -> Expression {
        let name = f.name.to_ascii_uppercase();
        let a = std::mem::take(&mut f.args);
        let out = match (name.as_str(), a.len()) {
            ("DATEADD", 3) if self.dates() => self.date_add(&a),
            ("DATEDIFF", 3) if self.dates() => self.date_diff(&a),
            ("DATEPART" | "DATE_PART", 2) if self.dates() => match date_part_word(&a[0]).as_deref()
            {
                Some("year" | "yyyy" | "yy") => Some(self.date_part("%Y", a[1].clone())),
                Some("month" | "mm" | "m") => Some(self.date_part("%m", a[1].clone())),
                Some("day" | "dd" | "d") => Some(self.date_part("%d", a[1].clone())),
                _ => None,
            },
            ("CONVERT", 2)
                if self.dates() && matches!(a[0], Expression::DataType(DataType::Date)) =>
            {
                Some(self.date_from_text(a[1].clone()))
            }
            ("CONVERT", 3) if self.dates() && is_varchar(&a[0]) && is_number(&a[2], "112") => {
                Some(cast(
                    self.call("STRFTIME", vec![string("%Y%m%d"), a[1].clone()]),
                    real(),
                ))
            }
            ("GETDATE", 0) if self.dates() => {
                Some(self.call("STRFTIME", vec![string("%s"), string("now")]))
            }
            ("EOMONTH", 1) if self.dates() => Some(self.call(
                "STRFTIME",
                vec![
                    string("%s"),
                    self.call(
                        "DATETIME",
                        vec![
                            a[0].clone(),
                            string("unixepoch"),
                            string("start of month"),
                            string("+1 month"),
                            string("-1 day"),
                        ],
                    ),
                ],
            )),
            ("DATEFROMPARTS", 3) | ("DATETIMEFROMPARTS", 7) if self.dates() => {
                Some(self.date_of_parts(&a))
            }
            // SqlRender's fix-ups of its own date rules for a string literal (module docs).
            ("JULIANDAY", 2)
                if self.dates() && is_unixepoch(&a[1]) && string_value(&a[0]).is_some() =>
            {
                Some(self.julianday(a[0].clone()))
            }
            ("STRFTIME", 3)
                if self.dates()
                    && is_unixepoch(&a[2])
                    && string_value(&a[1]).is_some()
                    && matches!(string_value(&a[0]), Some("%Y" | "%m" | "%d")) =>
            {
                let fmt = string_value(&a[0]).unwrap_or_default().to_string();
                Some(self.strftime(&fmt, a[1].clone()))
            }
            ("ISNULL", 2) => Some(self.call("COALESCE", a.clone())),
            ("NEWID", 0) => Some(self.call("RANDOM", vec![])),
            ("ISNUMERIC", 1) => Some(self.isnumeric(a[0].clone())),
            ("LEFT", 2) => Some(self.call(
                "SUBSTR",
                vec![self.text(a[0].clone()), number(1), a[1].clone()],
            )),
            ("RIGHT", 2) => Some(self.call(
                "SUBSTR",
                vec![
                    self.text(a[0].clone()),
                    Expression::Neg(Box::new(UnaryOp::new(a[1].clone()))),
                ],
            )),
            ("SQUARE", 1) => Some(paren(mul(paren(a[0].clone()), paren(a[0].clone())))),
            ("CONCAT", n) if n >= 2 => a.clone().into_iter().reduce(concatenation),
            _ => None,
        };
        if let Some(out) = out {
            return out;
        }
        f.args = a;
        match (name.as_str(), f.args.len()) {
            // Pinned: polyglot spells them `STDDEV` and `LOG(10, …)`.
            ("STDEV" | "LOG10", 1) => pin_to_target(&mut f, self.0.target),
            // Renamed in place, so `DISTINCT` stays: polyglot's `COUNT_BIG` → `COUNT` builds a
            // new call without it.
            ("COUNT_BIG" | "VAR", 1) => {
                f.name = if name == "VAR" { "VARIANCE" } else { "COUNT" }.to_string();
                pin_to_target(&mut f, self.0.target);
            }
            // `sqlite extended`: T-SQL date functions as written (polyglot would respell some).
            // `DATEADD`, `DATEDIFF` and `DATEPART` are kept by `date_guard` already.
            ("DATEFROMPARTS" | "DATETIMEFROMPARTS" | "EOMONTH" | "GETDATE", _) if !self.dates() => {
                pin_to_target(&mut f, self.0.target)
            }
            // `CONVERT(type, x, style)` to a type that is neither a string nor a date (those are
            // `date_guard`'s), type included: polyglot would drop the style.
            ("CONVERT", 3) => {
                if let Expression::DataType(t) = &f.args[0] {
                    if let Ok(this) = polyglot_sql::generate_data_type(t, DialectType::TSQL) {
                        f.args[0] = Expression::Var(Box::new(Var { this }));
                    }
                }
                pin_to_target(&mut f, self.0.target)
            }
            ("ROUND", 2) => {
                if let Some(ty) = round_cast_type(self.0.target) {
                    let x = f.args.remove(0);
                    f.args.insert(0, cast(x, named_type(ty)));
                }
            }
            _ => {}
        }
        Expression::Function(Box::new(f))
    }

    /// `CAST(x AS TEXT)` on `sqlite`; `x` on `sqlite extended` (SqlRender's `LEFT` / `RIGHT`).
    fn text(self, x: Expression) -> Expression {
        if extended(self.0) {
            x
        } else {
            cast(x, named_type("TEXT"))
        }
    }

    /// SqlRender's `ISNUMERIC(a)`: `a` keeps its digits through a cast to `numeric`.
    fn isnumeric(self, a: Expression) -> Expression {
        let trim = |x: Expression| self.call("TRIM", vec![x, string("0.")]);
        let numeric = cast(cast(a.clone(), named_type("numeric")), named_type("char"));
        let same = Expression::Eq(Box::new(BinaryOp::new(
            trim(numeric),
            trim(cast(a, named_type("char"))),
        )));
        case(same, number(1), Some(number(0)))
    }

    /// `CAST(STRFTIME('%s', DATETIME(d, 'unixepoch', (n)||' <unit>s')) AS REAL)`.
    fn date_add(self, a: &[Expression]) -> Option<Expression> {
        let unit = match date_part_word(&a[0])?.as_str() {
            "second" | "ss" | "s" => "seconds",
            "minute" | "mi" | "n" => "minutes",
            "hour" | "hh" => "hours",
            "day" | "dd" | "d" => "days",
            "month" | "mm" | "m" => "months",
            "year" | "yyyy" | "yy" => "years",
            _ => return None,
        };
        let shift = concatenation(paren(a[1].clone()), string(&format!(" {unit}")));
        let moved = self.call("DATETIME", vec![a[2].clone(), string("unixepoch"), shift]);
        Some(cast(
            self.call("STRFTIME", vec![string("%s"), moved]),
            real(),
        ))
    }

    fn date_diff(self, a: &[Expression]) -> Option<Expression> {
        let (s, e) = (a[1].clone(), a[2].clone());
        let unix = |fmt: &str, x: &Expression| {
            self.call(
                "STRFTIME",
                vec![string(fmt), x.clone(), string("unixepoch")],
            )
        };
        let seconds = |x: Expression| self.call("STRFTIME", vec![string("%s"), x]);
        let truncated = |fmt: &str, per: i64| {
            paren(div(
                paren(sub(seconds(unix(fmt, &e)), seconds(unix(fmt, &s)))),
                number(per),
            ))
        };
        Some(match date_part_word(&a[0])?.as_str() {
            "day" | "dd" | "d" => paren(sub(self.julianday(e), self.julianday(s))),
            "year" | "yyyy" | "yy" => paren(sub(self.strftime("%Y", e), self.strftime("%Y", s))),
            "month" | "mm" | "m" => {
                let months = |x: &Expression| {
                    paren(add(
                        mul(self.strftime("%Y", x.clone()), number(12)),
                        self.strftime("%m", x.clone()),
                    ))
                };
                let day_before = case(
                    Expression::Gte(Box::new(BinaryOp::new(
                        self.strftime("%d", e.clone()),
                        self.strftime("%d", s.clone()),
                    ))),
                    number(0),
                    Some(number(-1)),
                );
                paren(add(sub(months(&e), months(&s)), paren(day_before)))
            }
            "hour" | "hh" => truncated("%Y-%m-%d %H:00:00", 3600),
            "minute" | "mi" | "n" => truncated("%Y-%m-%d %H:%M:00", 60),
            "second" | "ss" | "s" => paren(sub(unix("%s", &e), unix("%s", &s))),
            _ => return None,
        })
    }

    /// `CAST(STRFTIME(<fmt>, d, 'unixepoch') AS INT)`.
    fn date_part(self, fmt: &str, d: Expression) -> Expression {
        cast(self.strftime(fmt, d), named_type("INT"))
    }

    /// `STRFTIME(<fmt>, d, 'unixepoch')`; for a `'YYYYMMDD'` literal and `%Y` / `%m` / `%d`,
    /// the matching digits as a number.
    fn strftime(self, fmt: &str, d: Expression) -> Expression {
        let digits = match fmt {
            "%Y" => Some((1, 4)),
            "%m" => Some((5, 2)),
            "%d" => Some((7, 2)),
            _ => None,
        };
        match digits {
            Some((from, len)) if string_value(&d).is_some() => cast(
                self.call("SUBSTR", vec![d, number(from), number(len)]),
                real(),
            ),
            _ => self.call("STRFTIME", vec![string(fmt), d, string("unixepoch")]),
        }
    }

    /// `JULIANDAY(d, 'unixepoch')`, a `'YYYYMMDD'` literal read as a date first.
    fn julianday(self, d: Expression) -> Expression {
        let d = if string_value(&d).is_some() {
            self.date_from_text(d)
        } else {
            d
        };
        self.call("JULIANDAY", vec![d, string("unixepoch")])
    }

    /// `x` read as `YYYYMMDD` text: `CAST(STRFTIME('%s', <YYYY-MM-DD>) AS REAL)`.
    fn date_from_text(self, x: Expression) -> Expression {
        let part = |args: Vec<Expression>| {
            let mut all = vec![cast(x.clone(), named_type("TEXT"))];
            all.extend(args);
            self.call("SUBSTR", all)
        };
        let ymd = [
            part(vec![number(1), number(4)]),
            string("-"),
            part(vec![number(5), number(2)]),
            string("-"),
            part(vec![number(7)]),
        ]
        .into_iter()
        .reduce(concatenation)
        .unwrap_or_else(Expression::null);
        cast(self.call("STRFTIME", vec![string("%s"), ymd]), real())
    }

    /// `DATEFROMPARTS` (3 parts) / `DATETIMEFROMPARTS` (7 parts) as SqlRender writes them.
    fn date_of_parts(self, a: &[Expression]) -> Expression {
        let padded = |x: &Expression, width: usize| {
            let digits = concatenation(
                string(&"0".repeat(width)),
                cast(x.clone(), named_type("INT")),
            );
            self.call(
                "SUBSTR",
                vec![cast(digits, named_type("TEXT")), number(-(width as i64))],
            )
        };
        let seps: &[(&str, usize)] = if a.len() == 7 {
            &[("-", 2), ("-", 2), (" ", 2), (":", 2), (":", 2), (".", 3)]
        } else {
            &[("-", 2), ("-", 2)]
        };
        let mut text = padded(&a[0], 4);
        for (i, (sep, width)) in seps.iter().enumerate() {
            text = concatenation(text, string(sep));
            text = concatenation(text, padded(&a[i + 1], *width));
        }
        self.call("STRFTIME", vec![string("%s"), text])
    }
}

fn is_unixepoch(e: &Expression) -> bool {
    string_value(e).is_some_and(|s| s.eq_ignore_ascii_case("unixepoch"))
}

fn is_varchar(e: &Expression) -> bool {
    match e {
        Expression::DataType(DataType::VarChar { .. }) => true,
        Expression::DataType(DataType::Custom { name }) => name.eq_ignore_ascii_case("VARCHAR"),
        _ => false,
    }
}

fn is_number(e: &Expression, n: &str) -> bool {
    matches!(e, Expression::Literal(l) if matches!(l.as_ref(), Literal::Number(v) if v == n))
}

// ---------------------------------------------------------------------------------------------
// Target side

/// SqlRender's spelling: `INT` as written, `VARCHAR[(n)]` as `TEXT`, `FLOAT` as `REAL`; a
/// temp table is created `TEMP`; index statements lose the table's schema.
pub(crate) fn spelling(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let ty = |t: &mut DataType| match t {
        DataType::Int {
            length: None,
            integer_spelling: false,
        } => *t = named_type("INT"),
        DataType::VarChar { .. } | DataType::TextWithLength { .. } => *t = named_type("TEXT"),
        DataType::Float { .. } => *t = real(),
        _ => {}
    };
    let e = transform_all(e, &|n| {
        Ok(match n {
            Expression::CreateTable(mut c) => {
                c.columns.iter_mut().for_each(|col| ty(&mut col.data_type));
                if c.temporary {
                    c.temporary = false;
                    c.table_modifier = Some("TEMP".to_string());
                }
                Expression::CreateTable(c)
            }
            Expression::AlterTable(mut a) => {
                for action in &mut a.actions {
                    if let AlterTableAction::AddColumn { column, .. } = action {
                        ty(&mut column.data_type);
                    }
                }
                Expression::AlterTable(a)
            }
            Expression::Cast(mut c) => {
                ty(&mut c.to);
                Expression::Cast(c)
            }
            Expression::DataType(mut t) => {
                ty(&mut t);
                Expression::DataType(t)
            }
            Expression::CreateIndex(mut c) => {
                c.table.schema = None;
                c.table.catalog = None;
                Expression::CreateIndex(c)
            }
            Expression::DropIndex(mut d) => {
                d.name.schema = None;
                d.name.catalog = None;
                d.table = None;
                Expression::DropIndex(d)
            }
            other => other,
        })
    })?;
    temp_schema_unquoted(e)
}

/// `temp.t` as written: polyglot quotes the schema name `temp`, a SQLite keyword (which is
/// valid, but SqlRender writes it bare). The schema is folded into the table's name, which
/// the generator prints as it is; only for names that need no quotes themselves.
fn temp_schema_unquoted(e: Expression) -> polyglot_sql::Result<Expression> {
    let fold = |t: &mut TableRef| {
        let is_temp = t.catalog.is_none()
            && t.schema
                .as_ref()
                .is_some_and(|s| !s.quoted && s.name.eq_ignore_ascii_case("temp"));
        if is_temp && !t.name.quoted && is_plain_name(&t.name.name) {
            let schema = t.schema.take().map(|s| s.name).unwrap_or_default();
            t.name.name = format!("{schema}.{}", t.name.name);
        }
    };
    transform_all(e, &|n| {
        Ok(match n {
            Expression::Table(mut t) => {
                fold(&mut t);
                Expression::Table(t)
            }
            Expression::DropTable(mut d) => {
                d.names.iter_mut().for_each(fold);
                Expression::DropTable(d)
            }
            Expression::Insert(mut i) => {
                fold(&mut i.table);
                Expression::Insert(i)
            }
            Expression::Update(mut u) => {
                fold(&mut u.table);
                Expression::Update(u)
            }
            Expression::Delete(mut d) => {
                fold(&mut d.table);
                Expression::Delete(d)
            }
            Expression::Truncate(mut t) => {
                fold(&mut t.table);
                Expression::Truncate(t)
            }
            Expression::AlterTable(mut a) => {
                fold(&mut a.name);
                Expression::AlterTable(a)
            }
            Expression::Analyze(mut a) => {
                if let Some(Expression::Table(t)) = a.this.as_deref_mut() {
                    fold(t);
                }
                Expression::Analyze(a)
            }
            other => other,
        })
    })
}

/// A name SQLite reads unquoted: a letter or `_`, then letters, digits and `_`.
fn is_plain_name(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// SqlRender's `IN (SELECT …) UNION` → `IN ((SELECT …)) UNION`: the subquery of an `IN` that
/// ends the branch in front of a `UNION` gets a second pair of parentheses. SQLite reads both
/// the same; SqlRender adds them so that its next rule, which drops the parentheses of a
/// `(SELECT …) UNION` branch, leaves the `IN` alone.
pub(crate) fn in_before_union(
    e: Expression,
    _ctx: &TransformCtx,
) -> polyglot_sql::Result<Expression> {
    transform_all(e, &|n| match n {
        Expression::Union(mut u) => {
            let branch = match &mut u.left {
                Expression::Union(inner) => &mut inner.right,
                other => other,
            };
            if let Expression::Select(s) = branch {
                let ends_in_where = s.group_by.is_none()
                    && s.having.is_none()
                    && s.qualify.is_none()
                    && s.windows.is_none()
                    && s.order_by.is_none()
                    && s.limit.is_none()
                    && s.offset.is_none()
                    && s.fetch.is_none();
                if let Some(w) = s.where_clause.as_mut().filter(|_| ends_in_where) {
                    double_parens(last_condition(&mut w.this));
                }
            }
            Ok(Expression::Union(u))
        }
        other => Ok(other),
    })
}

/// The condition written last in `e`: the right side of trailing `AND` / `OR`s.
fn last_condition(e: &mut Expression) -> &mut Expression {
    match e {
        Expression::And(op) | Expression::Or(op) => {
            crate::stack::grow(|| last_condition(&mut op.right))
        }
        other => other,
    }
}

fn double_parens(e: &mut Expression) {
    let Expression::In(i) = e else {
        return;
    };
    if !i.expressions.is_empty() || !matches!(i.query, Some(Expression::Select(_))) {
        return;
    }
    if let Some(query) = i.query.take() {
        i.query = Some(Expression::Subquery(Box::new(Subquery {
            this: query,
            alias: None,
            column_aliases: Vec::new(),
            alias_explicit_as: false,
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
        })));
    }
}

/// Last target pass: statements SqlRender writes in a shape polyglot has no node for, as a
/// `Command` printed from the translated nodes by the write dialect's generator.
pub(crate) fn statements(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let writer = crate::ast::polyglot_target(ctx.target, true);
    let d = Dialect::get_by_name(writer).ok_or_else(|| {
        polyglot_sql::Error::Internal(format!("dialect {writer} is not registered"))
    })?;
    let command = |text: String| Ok(Expression::Command(Box::new(Command { this: text })));
    let table = |t: &TableRef| d.generate(&Expression::Table(Box::new(t.clone())));
    match e {
        Expression::Truncate(t) => command(format!("DELETE FROM {}", table(&t.table)?)),
        Expression::AlterTable(a)
            if matches!(
                a.actions.as_slice(),
                [AlterTableAction::AlterColumn {
                    action: AlterColumnAction::SetDataType {
                        data_type: DataType::BigInt { .. },
                        ..
                    },
                    ..
                }]
            ) =>
        {
            command("SELECT 0".to_string())
        }
        Expression::AlterTable(a)
            if matches!(a.actions.as_slice(), [AlterTableAction::AddColumn { .. }])
                && writes_add_column(&ctx.statement) =>
        {
            // The writer leaves out SQLite's optional `COLUMN`; it stays where it is written.
            let prefix = format!("ALTER TABLE {} ADD ", table(&a.name)?);
            let text = d.generate(&Expression::AlterTable(a))?;
            match text.strip_prefix(&prefix) {
                Some(rest) => command(format!("{prefix}COLUMN {rest}")),
                None => command(text),
            }
        }
        Expression::CreateTable(mut ct) => {
            let Some(i) = ct
                .with_properties
                .iter()
                .position(|(k, _)| k == FROM_SELECT_INTO)
            else {
                return Ok(Expression::CreateTable(ct));
            };
            ct.with_properties.remove(i);
            select_into_layout(*ct, &d)
        }
        other => Ok(other),
    }
}

/// `CREATE [TEMP] TABLE t AS <query>` in SqlRender's layout for `SELECT … INTO`: `AS` on a
/// line of its own for a temp table or a query with `WITH`.
fn select_into_layout(mut ct: CreateTable, d: &Dialect) -> polyglot_sql::Result<Expression> {
    let Some(mut query) = ct.as_select.take() else {
        return Ok(Expression::CreateTable(Box::new(ct)));
    };
    let name = d.generate(&Expression::Table(Box::new(ct.name.clone())))?;
    let temp = ct.table_modifier.as_deref() == Some("TEMP") || ct.temporary;
    let with = match &query {
        Expression::Union(u) => u.with.is_some(),
        Expression::Intersect(u) => u.with.is_some(),
        Expression::Except(u) => u.with.is_some(),
        _ => false,
    } || super::statements::leftmost_select(&mut query)
        .is_some_and(|s| s.with.is_some());
    let as_ = if temp || with { "\nAS\n" } else { " AS\n" };
    let create = if temp {
        "CREATE TEMP TABLE"
    } else {
        "CREATE TABLE"
    };
    let body = super::tsql::select_layout(&query, d)?;
    Ok(Expression::Command(Box::new(Command {
        this: format!("{create} {name}{as_}{body}"),
    })))
}

/// Whether `stmt` writes `ADD COLUMN`.
fn writes_add_column(stmt: &str) -> bool {
    let words: Vec<String> = tokenize_sql(stmt)
        .into_iter()
        .map(|t| t.text.to_ascii_uppercase())
        .filter(|t| !t.trim().is_empty())
        .collect();
    words.windows(2).any(|w| w[0] == "ADD" && w[1] == "COLUMN")
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::tr;
    use crate::dialect::TargetDialect;

    fn lite(sql: &str) -> String {
        tr(sql, TargetDialect::Sqlite)
    }

    fn ext(sql: &str) -> String {
        tr(sql, TargetDialect::SqliteExtended)
    }

    #[test]
    fn temp_tables_live_in_the_temp_schema() {
        assert_eq!(
            lite("SELECT * FROM #my_temp;"),
            "SELECT * FROM temp.my_temp;"
        );
        assert_eq!(
            lite("SELECT #t.a FROM #t JOIN s.u ON #t.a = u.a"),
            "SELECT t.a FROM temp.t JOIN s.u ON t.a = u.a"
        );
        assert_eq!(
            lite("DROP TABLE #t; INSERT INTO #t SELECT 1; DELETE FROM #t WHERE a = 1"),
            "DROP TABLE temp.t;\nINSERT INTO temp.t SELECT 1;\nDELETE FROM temp.t WHERE a = 1"
        );
        assert_eq!(
            lite("IF OBJECT_ID('tempdb..#exp', 'U') IS NOT NULL DROP TABLE #exp;"),
            "DROP TABLE IF EXISTS temp.exp;"
        );
        // Created, not used: no schema.
        assert_eq!(
            lite("CREATE TABLE #c2 (c1 INT);"),
            "CREATE TEMP TABLE c2 (c1 INT);"
        );
        assert_eq!(lite("CREATE INDEX i ON #t (a)"), "CREATE INDEX i ON t(a)");
    }

    #[test]
    fn select_into_in_sqlrender_layout() {
        assert_eq!(
            lite("SELECT c1 INTO #c2 FROM t1;"),
            "CREATE TEMP TABLE c2\nAS\nSELECT\nc1\nFROM\nt1;\nANALYZE c2;"
        );
        assert_eq!(
            lite("SELECT c1 INTO t1 FROM t2;"),
            "CREATE TABLE t1 AS\nSELECT\nc1\nFROM\nt2;"
        );
        assert_eq!(lite("SELECT c INTO d;"), "CREATE TABLE d AS\nSELECT\nc;");
        assert_eq!(
            lite("WITH x AS (SELECT 1 AS a) SELECT a INTO t FROM x"),
            "CREATE TABLE t\nAS\nWITH x AS (SELECT 1 AS a) SELECT\na\nFROM\nx"
        );
        // A written `CREATE TABLE … AS` keeps polyglot's layout.
        assert_eq!(
            lite("CREATE TABLE t AS SELECT a FROM b"),
            "CREATE TABLE t AS SELECT a FROM b"
        );
    }

    #[test]
    fn dates_are_seconds_since_1970() {
        assert_eq!(
            lite("SELECT DATEADD(day, 30, d)"),
            "SELECT CAST(STRFTIME('%s', DATETIME(d, 'unixepoch', (30) || ' days')) AS REAL)"
        );
        assert_eq!(
            lite("SELECT DATEDIFF(day, s, e)"),
            "SELECT (JULIANDAY(e, 'unixepoch') - JULIANDAY(s, 'unixepoch'))"
        );
        assert_eq!(
            lite("SELECT YEAR(d), EOMONTH(d), GETDATE()"),
            "SELECT CAST(STRFTIME('%Y', d, 'unixepoch') AS INT), STRFTIME('%s', DATETIME(d, \
             'unixepoch', 'start of month', '+1 month', '-1 day')), STRFTIME('%s', 'now')"
        );
        assert_eq!(
            lite("SELECT DATEFROMPARTS(y, m, d)"),
            "SELECT STRFTIME('%s', SUBSTR(CAST('0000' || CAST(y AS INT) AS TEXT), -4) || '-' || \
             SUBSTR(CAST('00' || CAST(m AS INT) AS TEXT), -2) || '-' || SUBSTR(CAST('00' || \
             CAST(d AS INT) AS TEXT), -2))"
        );
        assert_eq!(
            lite("CREATE TABLE t (d DATETIME, e DATETIME2, f DATE)"),
            "CREATE TABLE t (d REAL, e REAL, f DATE)"
        );
        // As in SqlRender, a date string is not converted.
        assert_eq!(
            lite("INSERT INTO t (a, d) VALUES (1, '2020-01-31')"),
            "INSERT INTO t (a, d) VALUES (1, '2020-01-31')"
        );
    }

    #[test]
    fn extended_has_no_date_rules() {
        for (sql, want) in [
            ("SELECT DATEADD(day, 30, d)", "SELECT DATEADD(day, 30, d)"),
            ("SELECT DATEDIFF(day, s, e)", "SELECT DATEDIFF(day, s, e)"),
            ("SELECT YEAR(d)", "SELECT YEAR(d)"),
            (
                "SELECT DATEFROMPARTS(y, m, d)",
                "SELECT DATEFROMPARTS(y, m, d)",
            ),
            ("SELECT EOMONTH(d)", "SELECT EOMONTH(d)"),
            ("SELECT GETDATE()", "SELECT GETDATE()"),
            ("SELECT CAST(x AS DATE)", "SELECT CAST(x AS DATE)"),
            (
                "SELECT CONVERT(VARCHAR, d, 112)",
                "SELECT CONVERT(VARCHAR, d, 112)",
            ),
            (
                "SELECT CONVERT(VARCHAR(10), d, 120)",
                "SELECT CONVERT(VARCHAR(10), d, 120)",
            ),
        ] {
            assert_eq!(ext(sql), want, "{sql}");
        }
        assert_eq!(
            ext("CREATE TABLE t (d DATETIME, f DATE)"),
            "CREATE TABLE t (d DATETIME, f DATE)"
        );
        assert_eq!(
            ext("INSERT INTO t VALUES ('2020-01-31')"),
            "INSERT INTO t VALUES ('2020-01-31')"
        );
    }

    #[test]
    fn extended_drops_sqlrenders_emulations() {
        let sql = "SELECT RAND(), LEFT(a, 2), RIGHT(a, 2), LOG(a)";
        assert_eq!(
            lite(sql),
            "SELECT ((RANDOM() + 9223372036854775808) / 18446744073709551615), \
             SUBSTR(CAST(a AS TEXT), 1, 2), SUBSTR(CAST(a AS TEXT), -2), LOG(a)"
        );
        assert_eq!(
            ext(sql),
            "SELECT RANDOM(), SUBSTR(a, 1, 2), SUBSTR(a, -2), LOG(a)"
        );
    }

    #[test]
    fn functions() {
        let sql = "SELECT LOG(a, b), STDEV(a), VAR(a), SQUARE(a), CEILING(a), ISNULL(a, b), \
                   NEWID(), CONCAT(a, b, c), STRING_AGG(a, ',')";
        let want = "SELECT (LOG(a) / LOG(b)), STDEV(a), VARIANCE(a), ((a) * (a)), CEIL(a), \
                    COALESCE(a, b), RANDOM(), a || b || c, GROUP_CONCAT(a, ',')";
        assert_eq!(lite(sql), want);
        assert_eq!(ext(sql), want);
    }

    /// `COUNT_BIG(DISTINCT x)` keeps its `DISTINCT` (DQD's `COUNT_BIG(DISTINCT
    /// cdmTable.person_id)` denominators), as do the other aggregates the pass renames.
    #[test]
    fn count_big_distinct_keeps_distinct() {
        let sql = "SELECT COUNT_BIG(DISTINCT person_id), COUNT_BIG(*), COUNT_BIG(person_id), \
                   COUNT(DISTINCT person_id), VAR(DISTINCT x), STDEV(DISTINCT x), \
                   SUM(DISTINCT x), AVG(DISTINCT x), MIN(DISTINCT x), MAX(DISTINCT x) FROM t";
        let want = "SELECT COUNT(DISTINCT person_id), COUNT(*), COUNT(person_id), \
                    COUNT(DISTINCT person_id), VARIANCE(DISTINCT x), STDEV(DISTINCT x), \
                    SUM(DISTINCT x), AVG(DISTINCT x), MIN(DISTINCT x), MAX(DISTINCT x) FROM t";
        assert_eq!(lite(sql), want);
        assert_eq!(ext(sql), want);
    }

    /// DataQualityDashboard's `field_plausible_after_birth.sql`, rendered for
    /// `condition_occurrence.condition_start_date` without a cohort.
    const DQD_AFTER_BIRTH: &str = "SELECT num_violated_rows, CASE WHEN denominator.num_rows = 0 \
        THEN 0 ELSE 1.0*num_violated_rows/denominator.num_rows END AS pct_violated_rows, \
        denominator.num_rows AS num_denominator_rows FROM ( SELECT \
        COUNT_BIG(violated_rows.violating_field) AS num_violated_rows FROM ( /*violatedRowsBegin*/ \
        SELECT 'condition_occurrence.condition_start_date' AS violating_field, cdmTable.* \
        FROM cdm.condition_occurrence cdmTable JOIN cdm.person p \
        ON cdmTable.person_id = p.person_id WHERE cdmTable.condition_start_date IS NOT NULL AND \
        CAST(cdmTable.condition_start_date AS DATE) < COALESCE( CAST(p.birth_datetime AS DATE), \
        CAST(CONCAT( p.year_of_birth, COALESCE( RIGHT('0' + CAST(p.month_of_birth AS VARCHAR), 2), \
        '01' ), COALESCE( RIGHT('0' + CAST(p.day_of_birth AS VARCHAR), 2), '01' ) ) AS DATE) ) \
        /*violatedRowsEnd*/ ) violated_rows ) violated_row_count, ( SELECT COUNT_BIG(*) AS num_rows \
        FROM cdm.condition_occurrence cdmTable WHERE cdmTable.condition_start_date IS NOT NULL ) \
        denominator;";

    /// `ISNULL` and two-argument `COALESCE` reach SQLite as `COALESCE` wherever they are nested.
    #[test]
    fn nested_isnull_is_coalesce() {
        let mut failures = Vec::new();
        for sql in [
            "SELECT a FROM t WHERE x < ISNULL(CAST(y AS DATE), CAST(z AS DATE))",
            "SELECT CASE WHEN ISNULL(a, 0) > 1 THEN 1 END FROM t",
            "SELECT CAST(ISNULL(a, '20000101') AS DATE) FROM t",
            "SELECT a FROM t WHERE x < COALESCE(CAST(y AS DATE), CAST(z AS DATE))",
            "SELECT CASE WHEN COALESCE(a, 0) > 1 THEN 1 END FROM t",
            "SELECT CAST(COALESCE(a, '20000101') AS DATE) FROM t",
            "SELECT COALESCE(a, 0), coalesce(12, b), IFNULL(a, b) FROM t",
            DQD_AFTER_BIRTH,
        ] {
            for (label, out) in [("sqlite", lite(sql)), ("sqlite extended", ext(sql))] {
                if out.to_ascii_uppercase().contains("ISNULL") {
                    failures.push(format!("{label}: {sql}\n=> {out}"));
                } else if let Err(e) = polyglot_sql::parse_by_name(&out, "sqlite") {
                    failures.push(format!("{label}: {sql}\n=> {out}\nnot SQLite: {e}"));
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    }

    #[test]
    fn statements() {
        assert_eq!(lite("TRUNCATE TABLE #t"), "DELETE FROM temp.t");
        assert_eq!(lite("ALTER TABLE t ALTER COLUMN a BIGINT"), "SELECT 0");
        assert_eq!(
            lite("ALTER TABLE t ADD a INT, b DATETIME"),
            "ALTER TABLE t ADD a INT; ALTER TABLE t ADD b REAL"
        );
        assert_eq!(
            lite("ALTER TABLE t ADD COLUMN a INT"),
            "ALTER TABLE t ADD COLUMN a INT"
        );
        assert_eq!(
            lite("CREATE UNIQUE CLUSTERED INDEX i ON s.t (a); DROP INDEX i ON s.t"),
            "CREATE UNIQUE INDEX i ON t(a);\nDROP INDEX i"
        );
    }

    #[test]
    fn values_table() {
        assert_eq!(
            lite("SELECT drvd.name FROM (VALUES ('A', 1)) AS drvd(name, n) WHERE drvd.n = 1"),
            "SELECT values_table.name FROM (SELECT NULL AS name, NULL AS n WHERE (0 = 1) \
             UNION ALL VALUES ('A', 1)) AS values_table WHERE values_table.n = 1"
        );
    }

    #[test]
    fn set_operation_operands() {
        assert_eq!(
            lite("SELECT * FROM ((SELECT * FROM a) UNION ALL (SELECT * FROM b));"),
            "SELECT * FROM (SELECT * FROM a UNION ALL SELECT * FROM b);"
        );
        // An operand with `TOP` needs its own query.
        assert_eq!(
            lite("(SELECT TOP 1 a FROM b) UNION (SELECT a FROM c)"),
            "SELECT * FROM (SELECT a FROM b LIMIT 1) UNION SELECT a FROM c"
        );
        assert_eq!(
            lite(
                "SELECT a FROM x WHERE b = 1 AND y IN (SELECT y FROM z) UNION ALL SELECT a FROM w"
            ),
            "SELECT a FROM x WHERE b = 1 AND y IN ((SELECT y FROM z)) UNION ALL SELECT a FROM w"
        );
        assert_eq!(
            lite("SELECT a FROM x WHERE y IN (SELECT y FROM z) AND b = 1 UNION SELECT a FROM w"),
            "SELECT a FROM x WHERE y IN (SELECT y FROM z) AND b = 1 UNION SELECT a FROM w"
        );
    }

    /// SQLite's own `strftime(fmt, value)` (T-SQL has no `STRFTIME`, so it is target text,
    /// which SqlRender passes through) keeps its argument order; the unixepoch fix-up of a
    /// string literal still applies. DuckDB's output is unchanged.
    #[test]
    fn native_strftime_keeps_argument_order() {
        let sql = "SELECT strftime('%s', '2020-01-01'), strftime('%Y', d, 'unixepoch'), \
                   STRFTIME('%Y', '20000101', 'unixepoch') FROM t";
        assert_eq!(
            tr(sql, TargetDialect::DuckDb),
            "SELECT strftime('%s', '2020-01-01'), strftime('%Y', d, 'unixepoch'), \
             STRFTIME('%Y', '20000101', 'unixepoch') FROM t"
        );
        assert_eq!(
            lite(sql),
            "SELECT strftime('%s', '2020-01-01'), strftime('%Y', d, 'unixepoch'), \
             CAST(SUBSTR('20000101', 1, 4) AS REAL) FROM t"
        );
    }
}
