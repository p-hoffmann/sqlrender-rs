//! Redshift. DatabaseConnector runs Redshift SQL as SqlRender writes it, which keeps much of
//! T-SQL: Redshift has `DATEADD`, `DATEDIFF`, `DATEPART`, `CONVERT`, `#name` temp tables and
//! `TOP` of its own. The shared PostgreSQL-family passes do the rest (`||` concatenation,
//! `GETDATE()`, `IIF`, `ROUND`, `STDEV`, `UPDATE STATISTICS`, `USE`, …; see the profile).
//! Dates and functions that Redshift spells differently from PostgreSQL branch on the target
//! inside `dates` and `functions`.
//!
//! **Temp tables.** `#name` stays `#name` (a Redshift session temp table). polyglot strips the
//! `#` from a T-SQL temp table and writes `CREATE TEMPORARY TABLE` instead, so
//! [`hide_temp_tables`] (source side) hides the `#` behind a marker and [`spelling`] (target
//! side) puts it back.
//!
//! **Functions** ([`rewrite`], source side), as SqlRender writes them:
//!
//! | T-SQL | Redshift |
//! |---|---|
//! | `DATEFROMPARTS(y, m, d)` | `TO_DATE(TO_CHAR(y,'0000FM')\|\|'-'\|\|…, 'YYYY-MM-DD')` |
//! | `DATETIMEFROMPARTS(…)`, `DATETIME2FROMPARTS(…)`, `SMALLDATETIMEFROMPARTS(…)` | `CAST(TO_CHAR(y,'0000FM')\|\|'-'\|\|… as TIMESTAMP)` |
//! | `DATETIMEOFFSETFROMPARTS(…)`, `TODATETIMEOFFSET(d, tz)` | the same text with its offset, `as TIMESTAMPTZ` |
//! | `EOMONTH(d)` | `LAST_DAY(d)` |
//! | `GETUTCDATE()`, `SYSUTCDATETIME()` | `CURRENT_TIMESTAMP` |
//! | `STDEVP(a)` / `VARP(a)` | `STDDEV_POP(a)` / `VAR_POP(a)` |
//! | `ROUND(a, b, t)` | `case when t = 0 then ROUND(CAST(a AS FLOAT),b) else TRUNC(CAST(a AS FLOAT),b) end` |
//! | `CONVERT(VARBINARY, a, 1)` | `STRTOL(LEFT(a, 15), 16)` |
//! | `CONVERT(TIMESTAMPTZ, a)` | `CONVERT(TIMESTAMP WITH TIME ZONE, a)` |
//! | `ATN2`, `QUOTENAME`, `SPACE(n)` | `ATAN2`, `QUOTE_IDENT`, `REPEAT(' ',n)` |
//! | `STUFF(e, s, l, r)` | `SUBSTRING(e, 0,s)\|\|r\|\|SUBSTRING(e,s + l)` |
//! | `CHARINDEX(x, e, s)` | `case when CHARINDEX(x, SUBSTRING(e,s)) > 0 then (CHARINDEX(x, SUBSTRING(e,s)) + s - 1) else 0 end` |
//! | `CONCAT(a, b, c, …)` | `CONCAT(a,CONCAT(b,CONCAT(c, …)))` (Redshift's `CONCAT` takes two arguments) |
//! | `ISDATE(s)`, `ISNUMERIC(s)` | `REGEXP_INSTR(s, '<SqlRender's pattern>')` |
//! | `PATINDEX(p, e)` | `REGEXP_INSTR(e, <p as an anchored regex>)` |
//! | `TRY_CAST(a AS t)` | `CAST(a AS t)` |
//! | `a ^ b` | `a # b` (Redshift's bitwise XOR) |
//!
//! **Types**: `DATETIME`, `DATETIME2[(p)]`, `SMALLDATETIME` → `TIMESTAMP`; `DATETIMEOFFSET[(p)]`
//! → `TIMESTAMPTZ`; `MONEY` / `SMALLMONEY` → `DECIMAL(19, 4)` / `DECIMAL(10, 4)`; `FLOAT(n)` →
//! `FLOAT`, also `FLOAT(@p)` with an unrendered parameter (text, [`float_parameter`]); `UNIQUEIDENTIFIER` → `CHAR(36)`; `[N]TEXT` → `VARCHAR(MAX)`; `INT` stays `INT`.
//! `(VALUES …) AS x(a, b)` → `(SELECT NULL AS a, NULL AS b WHERE (0 = 1) UNION ALL SELECT … UNION
//! ALL SELECT …) AS values_table`.
//!
//! **Windows** ([`spelling`]): an `OVER (… ORDER BY …)` without a frame gets `ROWS UNBOUNDED
//! PRECEDING` (Redshift requires a frame for an ordered aggregate window), except on
//! `ROW_NUMBER`, `RANK`, `DENSE_RANK`, `PERCENT_RANK`, `CUME_DIST`, `NTILE`, `LAG` and `LEAD`,
//! which take no frame (one written there is removed).
//!
//! **Statements** ([`statements`]):
//! - `CREATE [CLUSTERED] INDEX …` and `DROP INDEX …` → `-- redshift does not support indexes`.
//! - Table distribution, for a statement that ends in `;` (SqlRender's patterns do):
//!   - `CREATE TABLE t (…)` gets `DISTKEY(person_id)` (else `subject_id`, else `analysis_id`)
//!     if it has such a column, else `DISTSTYLE ALL`.
//!   - `[WITH …] SELECT … INTO t FROM …` → `CREATE TABLE t DISTKEY(k) AS …` ([`select_into`]),
//!     `k` the alias of a selected `person_id` (else `subject_id`, else `analysis_id`) column,
//!     or the column itself, else `DISTSTYLE ALL`; always `DISTSTYLE ALL` without a `FROM`.
//!     Written in SqlRender's layout: `AS`, `WITH`, the first CTE's name, its `AS`, `SELECT`,
//!     the select list and `FROM` on lines of their own.
//!   - `--HINT DISTRIBUTE_ON_KEY(k)` / `DISTRIBUTE_ON_RANDOM` / `SORT_ON_KEY([type]:keys)` on
//!     either ([`super::hints::place`]) → `DISTKEY(k)` / `DISTSTYLE EVEN` / `[type] SORTKEY(keys)`
//!     instead, on lines of their own (a query's `WITH` then stays on the `SELECT` line).
//! - `WITH … INSERT INTO t SELECT …` → `INSERT INTO t WITH … SELECT …` (Redshift's order).
//! - `ALTER TABLE t ADD a …, b …` → one `ALTER TABLE t ADD COLUMN …` per column (see `expand`).

use super::build::{add, cast, named_type, number, paren, string, sub, target_func, VERBATIM};
use super::concat::concatenation;
use super::functions::case;
use super::hints::{DISTRIBUTION, SORT_KEY};
use super::statements::{into_as_create_table, leftmost_select};
use super::temp_tables::{is_temp, rename};
use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use polyglot_sql::expressions::{
    AlterTableAction, BinaryOp, Command, CreateTable, DataType, Function, Identifier, Literal, Raw,
    Select, TrimFunc, TrimPosition, Var, WindowFrame, WindowFrameBound, WindowFrameKind,
};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{Dialect, Expression};

/// Stands in for a temp table's `#` while polyglot transforms the tree (see the module docs).
pub(super) const TEMP_MARK: &str = "ohdsi_temp__";

/// A call [`spelling`] prints as `a # b` (polyglot prints its XOR node as `^`).
pub(super) const XOR_MARK: &str = "ohdsi:xor";

/// Name prefix of a one-argument call [`spelling`] prints as `CAST(arg as TYPE)`, as
/// SqlRender's Redshift patterns write their casts.
pub(super) const VERBATIM_CAST: &str = "ohdsi:cast:";

/// Table property marking a `CREATE TABLE` made from `SELECT … INTO` (rendered by
/// [`statements`], which removes it).
pub(super) const FROM_SELECT_INTO: &str = "ohdsi:select-into";

/// Table property holding the distribution [`select_into`] infers from the select list. A
/// hint wins; [`statements`] always removes it.
pub(super) const DEFAULT_DISTRIBUTION: &str = "ohdsi:default-distribution";

/// Columns SqlRender distributes a Redshift table on, in order of preference.
const DISTRIBUTION_KEYS: [&str; 3] = ["person_id", "subject_id", "analysis_id"];

const ALL: &str = "DISTSTYLE ALL";

const NO_INDEXES: &str = "-- redshift does not support indexes";

/// SqlRender's `ISDATE` pattern, as its replacement writes it.
const DATE_PATTERN: &str = r"^(\\d{4}[/\-]?[01]\\d[/\-]?[0123]\\d)([ T]([0-1][0-9]|[2][0-3]):([0-5][0-9])(:[0-5][0-9](.\\d+)?)?)?$";

/// SqlRender's `ISNUMERIC` pattern, as its replacement writes it.
const NUMBER_PATTERN: &str = r"^[\-\+]?(\\d*\\.)?\\d+([Ee][\-\+]?\\d+)?$";

// ---------------------------------------------------------------------------------------------
// Text, before parsing

/// SqlRender's `FLOAT(@s)` → `FLOAT` for a precision that is an unrendered parameter
/// (`FLOAT(@p)`), which does not parse; a number there is dropped on the tree (`FLOAT(n)` →
/// `FLOAT`). `None`: unchanged.
pub(crate) fn float_parameter(stmt: &str, _ctx: &TransformCtx) -> Option<String> {
    if !stmt.contains('@') {
        return None;
    }
    let tokens = crate::tokenize::tokenize_sql(stmt);
    let spans: Vec<(usize, usize)> = tokens
        .windows(4)
        .enumerate()
        .filter(|(i, w)| {
            w[0].text.eq_ignore_ascii_case("FLOAT")
                && !w[0].in_quotes
                && (*i == 0 || !matches!(tokens[i - 1].text.as_str(), "." | "["))
                && w[1].text == "("
                && w[2].text.starts_with('@')
                && !w[2].in_quotes
                && w[3].text == ")"
        })
        .map(|(_, w)| (w[0].end, w[3].end))
        .collect();
    if spans.is_empty() {
        return None;
    }
    let mut out = stmt.to_string();
    for (from, to) in spans.into_iter().rev() {
        out.replace_range(from..to, "");
    }
    Some(out)
}

// ---------------------------------------------------------------------------------------------
// Source side

/// `name(args…)`, printed exactly so on Redshift (see [`super::build::verbatim`]): polyglot's
/// Redshift generator respells `DATEADD`, `DATEDIFF` and `DATEPART` (upper-case date parts,
/// `EXTRACT`). The arguments are still translated.
pub(super) fn verbatim(name: &str, args: Vec<Expression>) -> Expression {
    super::build::verbatim(TargetDialect::Redshift, name, args)
}

/// `CAST(e as ty)`, printed exactly so on Redshift (see [`VERBATIM_CAST`]).
pub(super) fn cast_as(e: Expression, ty: &str) -> Expression {
    target_func(
        TargetDialect::Redshift,
        &format!("{VERBATIM_CAST}{ty}"),
        vec![e],
    )
}

/// Before `statements::rewrite`, for a statement that ends in `;`: `[WITH …] SELECT … INTO t`
/// as `CREATE TABLE t AS …`, marked for SqlRender's layout, with the distribution it gets
/// unless a hint says otherwise.
pub(crate) fn select_into(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    if !ctx.terminated {
        return Ok(e);
    }
    let was_query = matches!(
        e,
        Expression::Select(_)
            | Expression::Union(_)
            | Expression::Intersect(_)
            | Expression::Except(_)
    );
    Ok(match into_as_create_table(e) {
        Expression::CreateTable(mut ct) if was_query => {
            let d = ct
                .as_select
                .as_mut()
                .and_then(leftmost_select)
                .and_then(|s| query_distribution(s))
                .unwrap_or_else(|| ALL.to_string());
            ct.with_properties
                .push((FROM_SELECT_INTO.to_string(), String::new()));
            ct.with_properties
                .push((DEFAULT_DISTRIBUTION.to_string(), d));
            Expression::CreateTable(ct)
        }
        other => other,
    })
}

/// `DISTKEY(k)` for a table made from `select`, if it selects a distribution key column (see
/// the module docs). Only with a `FROM`, as in SqlRender's patterns.
fn query_distribution(select: &Select) -> Option<String> {
    select.from.as_ref()?;
    DISTRIBUTION_KEYS.iter().find_map(|k| {
        select.expressions.iter().find_map(|item| match item {
            Expression::Column(c) if is_key(&c.name, k) => Some(distkey(k)),
            Expression::Alias(a) => match &a.this {
                Expression::Column(c) if is_key(&c.name, k) => Some(distkey(&a.alias.name)),
                _ => None,
            },
            _ => None,
        })
    })
}

fn is_key(name: &Identifier, key: &str) -> bool {
    name.name.eq_ignore_ascii_case(key)
}

fn distkey(key: &str) -> String {
    format!("DISTKEY({key})")
}

/// `#name` → [`TEMP_MARK`]`name`, so polyglot's T-SQL temp-table rewrite leaves it alone.
pub(crate) fn hide_temp_tables(
    e: Expression,
    _ctx: &TransformCtx,
) -> polyglot_sql::Result<Expression> {
    let ident = |i: &mut Identifier| {
        if is_temp(i) {
            i.name = format!("{TEMP_MARK}{}", &i.name[1..]);
        }
    };
    let stage = |s: &mut String| {
        if let Some(dot) = s.rfind('.') {
            if s[dot + 1..].starts_with('#') {
                s.replace_range(dot + 1..dot + 2, TEMP_MARK);
            }
        }
    };
    rename(e, &ident, &stage)
}

/// The Redshift-only function, type and `VALUES` rules (see the module docs). Runs after
/// `functions::rewrite`, whose `ROUND(a, b)` cast would otherwise apply twice.
pub(crate) fn rewrite(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let f = Fns(ctx.target);
    transform_all(e, &|n| {
        Ok(match n {
            Expression::Function(func) => f.function(*func),
            Expression::TryCast(mut c) | Expression::Cast(mut c) => {
                column_type(&mut c.to);
                Expression::Cast(c)
            }
            Expression::DataType(mut t) => {
                column_type(&mut t);
                Expression::DataType(t)
            }
            // T-SQL's `LEN`, polyglot's `Length`.
            Expression::Length(u) => f.call("CHAR_LENGTH", vec![u.this]),
            Expression::BitwiseXor(op) => {
                let op = *op;
                f.call(XOR_MARK, vec![op.left, op.right])
            }
            Expression::CreateTable(mut c) => {
                c.columns
                    .iter_mut()
                    .for_each(|col| column_type(&mut col.data_type));
                Expression::CreateTable(c)
            }
            Expression::AlterTable(mut a) => {
                for action in &mut a.actions {
                    if let AlterTableAction::AddColumn { column, .. } = action {
                        column_type(&mut column.data_type);
                    }
                }
                Expression::AlterTable(a)
            }
            Expression::Select(s) => super::sqlite::values_tables(*s, ctx),
            other => other,
        })
    })
}

/// SqlRender's Redshift types (see the module docs); anything else unchanged.
fn column_type(t: &mut DataType) {
    let name = match t {
        DataType::Custom { name } => name.to_ascii_uppercase(),
        DataType::Timestamp { timezone: true, .. } => "DATETIMEOFFSET".to_string(),
        DataType::Timestamp { .. } => "DATETIME".to_string(),
        DataType::Float { .. } => "FLOAT".to_string(),
        DataType::Text => "TEXT".to_string(),
        DataType::Uuid => "UNIQUEIDENTIFIER".to_string(),
        _ => return,
    };
    let new = match name.split('(').next().unwrap_or("").trim() {
        "DATETIME" | "DATETIME2" | "SMALLDATETIME" => "TIMESTAMP",
        "DATETIMEOFFSET" => "TIMESTAMPTZ",
        "MONEY" => "DECIMAL(19, 4)",
        "SMALLMONEY" => "DECIMAL(10, 4)",
        "FLOAT" => "FLOAT",
        "UNIQUEIDENTIFIER" => "CHAR(36)",
        "TEXT" | "NTEXT" => "VARCHAR(MAX)",
        _ => return,
    };
    *t = named_type(new);
}

/// The function rules, written for the target.
#[derive(Clone, Copy)]
struct Fns(TargetDialect);

impl Fns {
    fn call(self, name: &str, args: Vec<Expression>) -> Expression {
        target_func(self.0, name, args)
    }

    /// `name` without parentheses (`CURRENT_TIMESTAMP`).
    fn keyword(self, name: &str) -> Expression {
        let mut f = self.call(name, vec![]);
        if let Expression::Function(f) = &mut f {
            f.no_parens = true;
        }
        f
    }

    fn function(self, f: Function) -> Expression {
        let name = f.name.to_ascii_uppercase();
        let a = &f.args;
        let clock = ["-", "-", " ", ":", ":"];
        match (name.as_str(), a.len()) {
            ("DATEFROMPARTS", 3) => {
                let text = self.parts(a, &clock[..2]);
                self.call("TO_DATE", vec![text, string("YYYY-MM-DD")])
            }
            ("DATETIMEFROMPARTS", 7) => {
                let text = concatenation(self.parts(&a[..6], &clock), string("."));
                let text = concatenation(text, self.to_char(a[6].clone(), "000FM"));
                cast_as(text, "TIMESTAMP")
            }
            ("DATETIME2FROMPARTS", 8) => {
                let mut text = self.parts(&a[..6], &clock);
                if !(is_zero(&a[6]) && is_zero(&a[7])) {
                    text = concatenation(text, string("."));
                    text = concatenation(text, self.fractions(&a[6], &a[7]));
                }
                cast_as(text, "TIMESTAMP")
            }
            ("SMALLDATETIMEFROMPARTS", 5) => cast_as(self.parts(a, &clock[..4]), "TIMESTAMP"),
            ("DATETIMEOFFSETFROMPARTS", 10) => {
                let mut text = self.parts(&a[..6], &clock);
                if !(is_zero(&a[6]) && is_zero(&a[9])) {
                    text = concatenation(text, string("."));
                    text = concatenation(text, self.fractions(&a[6], &a[9]));
                }
                let (h, m) = (a[7].clone(), a[8].clone());
                let sign = case(
                    Expression::Gte(Box::new(BinaryOp::new(h.clone(), number(0)))),
                    string("+"),
                    Some(string("-")),
                );
                text = concatenation(text, sign);
                text = concatenation(text, self.to_char(self.call("ABS", vec![h]), "00FM"));
                text = concatenation(text, string(":"));
                text = concatenation(text, self.to_char(self.call("ABS", vec![m]), "00FM"));
                cast_as(text, "TIMESTAMPTZ")
            }
            ("TODATETIMEOFFSET", 2) => {
                let d = cast_as(a[0].clone(), "TIMESTAMP");
                let text = self.to_char(d, "YYYY-MM-DD HH24:MI:SS.US");
                cast_as(concatenation(text, a[1].clone()), "TIMESTAMPTZ")
            }
            ("EOMONTH", 1) => self.call("LAST_DAY", f.args),
            ("GETUTCDATE" | "SYSUTCDATETIME", 0) => self.keyword("CURRENT_TIMESTAMP"),
            ("STDEVP", 1) => self.call("STDDEV_POP", f.args),
            ("VARP", 1) => self.call("VAR_POP", f.args),
            ("ATN2", 2) => self.call("ATAN2", f.args),
            ("QUOTENAME", 1) => self.call("QUOTE_IDENT", f.args),
            ("SPACE", 1) => self.call("REPEAT", vec![string(" "), a[0].clone()]),
            ("ROUND", 3) => {
                let value = cast(a[0].clone(), named_type("FLOAT"));
                let (len, trunc) = (a[1].clone(), a[2].clone());
                case(
                    Expression::Eq(Box::new(BinaryOp::new(trunc, number(0)))),
                    self.call("ROUND", vec![value.clone(), len.clone()]),
                    Some(self.call("TRUNC", vec![value, len])),
                )
            }
            ("STUFF", 4) => {
                let (e, start, len, with) =
                    (a[0].clone(), a[1].clone(), a[2].clone(), a[3].clone());
                let head = self.call("SUBSTRING", vec![e.clone(), number(0), start.clone()]);
                let tail = self.call("SUBSTRING", vec![e, add(start, len)]);
                concatenation(concatenation(head, with), tail)
            }
            ("CHARINDEX", 3) => {
                let (x, e, start) = (a[0].clone(), a[1].clone(), a[2].clone());
                let found = || {
                    let rest = self.call("SUBSTRING", vec![e.clone(), start.clone()]);
                    self.call("CHARINDEX", vec![x.clone(), rest])
                };
                case(
                    Expression::Gt(Box::new(BinaryOp::new(found(), number(0)))),
                    paren(sub(add(found(), start.clone()), number(1))),
                    Some(number(0)),
                )
            }
            // polyglot's Redshift generator prints `CONCAT` as `||`.
            ("CONCAT", n) if n >= 2 => {
                let mut args = f.args;
                let mut acc = args.pop().unwrap_or_else(Expression::null);
                while let Some(prev) = args.pop() {
                    acc = verbatim("CONCAT", vec![prev, acc]);
                }
                acc
            }
            ("ISDATE", 1) => self.call("REGEXP_INSTR", vec![a[0].clone(), string(DATE_PATTERN)]),
            ("ISNUMERIC", 1) => {
                self.call("REGEXP_INSTR", vec![a[0].clone(), string(NUMBER_PATTERN)])
            }
            ("PATINDEX", 2) => self.patindex(a[0].clone(), a[1].clone()),
            ("CONVERT", 3)
                if matches!(&a[0], Expression::DataType(DataType::VarBinary { .. }))
                    && is_number(&a[2], "1") =>
            {
                let left = self.call("LEFT", vec![a[1].clone(), number(15)]);
                self.call("STRTOL", vec![left, number(16)])
            }
            // The type is `column_type`'s by now (children first).
            ("CONVERT", 2)
                if matches!(&a[0], Expression::DataType(DataType::Custom { name })
                    if name == "TIMESTAMPTZ") =>
            {
                // polyglot's Redshift generator prints `CONVERT` as `CAST`.
                let tz = Expression::Var(Box::new(Var {
                    this: "TIMESTAMP WITH TIME ZONE".to_string(),
                }));
                verbatim("CONVERT", vec![tz, a[1].clone()])
            }
            _ => Expression::Function(Box::new(f)),
        }
    }

    /// `TO_CHAR(e, fmt)`.
    fn to_char(self, e: Expression, fmt: &str) -> Expression {
        self.call("TO_CHAR", vec![e, string(fmt)])
    }

    /// `TO_CHAR(a0,'0000FM')||'<sep>'||TO_CHAR(a1,'00FM')||…`, one separator per later part.
    fn parts(self, a: &[Expression], seps: &[&str]) -> Expression {
        let mut text = self.to_char(a[0].clone(), "0000FM");
        for (sep, arg) in seps.iter().zip(&a[1..]) {
            text = concatenation(text, string(sep));
            text = concatenation(text, self.to_char(arg.clone(), "00FM"));
        }
        text
    }

    /// `TO_CHAR(fractions,repeat('0', precision) || 'FM')`.
    fn fractions(self, fractions: &Expression, precision: &Expression) -> Expression {
        let zeros = self.call("repeat", vec![string("0"), precision.clone()]);
        let fmt = concatenation(zeros, string("FM"));
        self.call("TO_CHAR", vec![fractions.clone(), fmt])
    }

    /// `PATINDEX(p, e)`: the position of `p` (a `LIKE` pattern) in `e`, through a regex.
    fn patindex(self, p: Expression, e: Expression) -> Expression {
        let left = || self.call("LEFT", vec![p.clone(), number(1)]);
        let right = || self.call("RIGHT", vec![p.clone(), number(1)]);
        let eq = |l, r| Expression::Eq(Box::new(BinaryOp::new(l, r)));
        let neq = |l, r| Expression::Neq(Box::new(BinaryOp::new(l, r)));
        let and = |l, r| Expression::And(Box::new(BinaryOp::new(l, r)));
        let start = case(
            and(neq(left(), string("%")), eq(right(), string("%"))),
            string("^"),
            Some(string("")),
        );
        let end = case(
            and(eq(left(), string("%")), neq(right(), string("%"))),
            string("$"),
            Some(string("")),
        );
        let body = Expression::Trim(Box::new(TrimFunc {
            this: self.call("REPLACE", vec![p.clone(), string("_"), string(".")]),
            characters: Some(string("%")),
            position: TrimPosition::Both,
            sql_standard_syntax: true,
            position_explicit: false,
            inferred_type: None,
        }));
        let regex = concatenation(concatenation(start, body), end);
        self.call("REGEXP_INSTR", vec![e, regex])
    }
}

fn is_number(e: &Expression, n: &str) -> bool {
    matches!(e, Expression::Literal(l) if matches!(l.as_ref(), Literal::Number(v) if v == n))
}

fn is_zero(e: &Expression) -> bool {
    is_number(e, "0")
}

// ---------------------------------------------------------------------------------------------
// Target side

/// `#name` back from [`hide_temp_tables`], `INT` as written, `a # b`, and the window frames
/// Redshift needs (see the module docs).
pub(crate) fn spelling(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let writer = crate::ast::polyglot_target(ctx.target, true);
    let d = Dialect::get_by_name(writer).ok_or_else(|| {
        polyglot_sql::Error::Internal(format!("dialect {writer} is not registered"))
    })?;
    let print = |args: &[Expression]| {
        args.iter()
            .map(|a| d.generate(a))
            .collect::<polyglot_sql::Result<Vec<_>>>()
    };
    let raw = |sql: String| Expression::Raw(Raw { sql });
    let ident = |i: &mut Identifier| {
        if let Some(rest) = i.name.strip_prefix(TEMP_MARK) {
            i.name = format!("#{rest}");
        }
    };
    let stage = |s: &mut String| {
        if let Some(at) = s.find(TEMP_MARK) {
            s.replace_range(at..at + TEMP_MARK.len(), "#");
        }
    };
    let e = rename(e, &ident, &stage)?;
    let e = super::tsql::int_as_written(e)?;
    transform_all(e, &|n| {
        Ok(match n {
            Expression::Function(f) if f.name == XOR_MARK => raw(print(&f.args)?.join(" # ")),
            Expression::Function(f) if f.name.starts_with(VERBATIM) => {
                raw(super::build::verbatim_text(&f, &d).unwrap_or_else(|| Ok(String::new()))?)
            }
            Expression::Function(f) if f.name.starts_with(VERBATIM_CAST) => raw(format!(
                "CAST({} as {})",
                print(&f.args)?.join(", "),
                &f.name[VERBATIM_CAST.len()..]
            )),
            // T-SQL has no `LIMIT`: polyglot made it from `TOP`, which Redshift has.
            Expression::Select(mut s)
                if s.offset.is_none()
                    && s.distinct_on.is_none()
                    && s.limit
                        .as_ref()
                        .is_some_and(|l| !l.percent && l.comments.is_empty())
                    && !s.expressions.is_empty() =>
            {
                if let Some(limit) = s.limit.take() {
                    let distinct = if std::mem::take(&mut s.distinct) {
                        "DISTINCT "
                    } else {
                        ""
                    };
                    let n = d.generate(&limit.this)?;
                    let first = d.generate(&s.expressions[0])?;
                    s.expressions[0] = raw(format!("TOP {n} {distinct}{first}"));
                }
                Expression::Select(s)
            }
            Expression::WindowFunction(mut w) => {
                if is_ranking(&w.this) {
                    if w.over
                        .frame
                        .as_ref()
                        .is_some_and(is_rows_unbounded_preceding)
                    {
                        w.over.frame = None;
                    }
                } else if !w.over.order_by.is_empty() && w.over.frame.is_none() {
                    w.over.frame = Some(WindowFrame {
                        kind: WindowFrameKind::Rows,
                        start: WindowFrameBound::UnboundedPreceding,
                        end: None,
                        exclude: None,
                        kind_text: None,
                        start_side_text: None,
                        end_side_text: None,
                    });
                }
                // polyglot prints a window that is only a name, `OVER (w)`, as `OVER w`.
                let o = &w.over;
                match &o.window_name {
                    Some(name)
                        if o.partition_by.is_empty()
                            && o.order_by.is_empty()
                            && o.frame.is_none() =>
                    {
                        let call = d.generate(&w.this)?;
                        let name = d.generate(&Expression::Identifier(name.clone()))?;
                        raw(format!("{call} OVER ({name})"))
                    }
                    _ => Expression::WindowFunction(w),
                }
            }
            other => other,
        })
    })
}

/// Window functions that take no frame.
fn is_ranking(e: &Expression) -> bool {
    matches!(
        e,
        Expression::RowNumber(_)
            | Expression::Rank(_)
            | Expression::DenseRank(_)
            | Expression::PercentRank(_)
            | Expression::CumeDist(_)
            | Expression::NTile(_)
            | Expression::Ntile(_)
            | Expression::Lag(_)
            | Expression::Lead(_)
    )
}

fn is_rows_unbounded_preceding(f: &WindowFrame) -> bool {
    f.kind == WindowFrameKind::Rows
        && f.start == WindowFrameBound::UnboundedPreceding
        && f.end.is_none()
        && f.exclude.is_none()
}

/// Last target pass: the statement-level rules (see the module docs). A statement SqlRender
/// writes in a shape polyglot has no node for becomes a `Command` printed from the
/// translated nodes by the write dialect's generator.
pub(crate) fn statements(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let writer = crate::ast::polyglot_target(ctx.target, true);
    let d = Dialect::get_by_name(writer).ok_or_else(|| {
        polyglot_sql::Error::Internal(format!("dialect {writer} is not registered"))
    })?;
    match e {
        Expression::CreateIndex(_) | Expression::DropIndex(_) => {
            Ok(Expression::Command(Box::new(Command {
                this: NO_INDEXES.to_string(),
            })))
        }
        Expression::CreateTable(ct) => create_table(*ct, ctx, &d),
        other => Ok(other),
    }
}

/// A `CREATE TABLE` with its distribution and sort key (see the module docs).
fn create_table(
    mut ct: CreateTable,
    ctx: &TransformCtx,
    d: &Dialect,
) -> polyglot_sql::Result<Expression> {
    let from_select_into = take_property(&mut ct, FROM_SELECT_INTO).is_some();
    let default = take_property(&mut ct, DEFAULT_DISTRIBUTION);
    let hinted = take_property(&mut ct, DISTRIBUTION).map(|p| hinted_distribution(&p));
    let sort = take_property(&mut ct, SORT_KEY);
    let with_columns = ct.as_select.is_none() && !ct.columns.is_empty();
    if !ctx.terminated || !(from_select_into || with_columns) {
        return Ok(Expression::CreateTable(Box::new(ct)));
    }
    // A hint replaces the distribution the table would get otherwise, even when it only
    // names a sort key: SqlRender's hint patterns come first.
    let hint = hinted.is_some() || sort.is_some();
    let distribution = if hint {
        hinted
    } else if from_select_into {
        default
    } else {
        Some(
            DISTRIBUTION_KEYS
                .iter()
                .find(|k| ct.columns.iter().any(|c| is_key(&c.name, k)))
                .map_or_else(|| ALL.to_string(), |k| distkey(k)),
        )
    };
    let lines: Vec<String> = distribution.into_iter().chain(sort).collect();
    let text = match ct.as_select.take() {
        None => {
            let table = d.generate(&Expression::CreateTable(Box::new(ct)))?;
            format!("{table}\n{}", lines.join("\n"))
        }
        Some(query) => {
            let name = d.generate(&Expression::Table(Box::new(ct.name.clone())))?;
            let body = if hint {
                super::tsql::select_layout(&query, d)?
            } else {
                with_layout(&query, d)?
            };
            let head = match lines.as_slice() {
                [one] if one == ALL => format!(" {ALL}"),
                _ => format!("\n{}", lines.join("\n")),
            };
            format!("CREATE TABLE {name}{head}\nAS\n{body}")
        }
    };
    Ok(Expression::Command(Box::new(Command { this: text })))
}

/// A hinted `DISTRIBUTION` property (PDW's spelling, see `hints::place`) in Redshift's.
fn hinted_distribution(property: &str) -> String {
    match property
        .strip_prefix("HASH(")
        .and_then(|k| k.strip_suffix(')'))
    {
        Some(key) => distkey(key),
        None => "DISTSTYLE EVEN".to_string(),
    }
}

/// `query` in SqlRender's layout for `[WITH …] SELECT … INTO` without a hint: `WITH`, the
/// first CTE's name and its `AS` on lines of their own, then the rest of the CTEs, and
/// `SELECT`, the select list and `FROM` on lines of their own (see `tsql::select_layout`).
fn with_layout(query: &Expression, d: &Dialect) -> polyglot_sql::Result<String> {
    let laid_out = super::tsql::select_layout(query, d)?;
    let with = match query {
        Expression::Select(s) => s.with.as_ref(),
        Expression::Union(u) => u.with.as_ref(),
        Expression::Intersect(i) => i.with.as_ref(),
        Expression::Except(x) => x.with.as_ref(),
        _ => None,
    };
    let Some(first) = with.and_then(|w| w.ctes.first()) else {
        return Ok(laid_out);
    };
    let printed = d.generate(&Expression::Cte(Box::new(first.clone())))?;
    let body = d.generate(&first.this)?;
    let Some(name) = printed
        .strip_suffix(&format!("({body})"))
        .and_then(|h| h.strip_suffix(" AS "))
    else {
        return Ok(laid_out);
    };
    let Some(rest) = laid_out
        .strip_prefix("WITH ")
        .and_then(|r| r.strip_prefix(name))
        .and_then(|r| r.strip_prefix(" AS "))
    else {
        return Ok(laid_out);
    };
    let rest = match rest.find(" SELECT\n") {
        Some(at) => format!(
            "{}\nSELECT\n{}",
            &rest[..at],
            &rest[at + " SELECT\n".len()..]
        ),
        None => rest.to_string(),
    };
    Ok(format!("WITH\n{name}\nAS\n{rest}"))
}

fn take_property(ct: &mut CreateTable, name: &str) -> Option<String> {
    let i = ct
        .with_properties
        .iter()
        .position(|(k, _)| k.eq_ignore_ascii_case(name))?;
    Some(ct.with_properties.remove(i).1)
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::tr;
    use crate::dialect::TargetDialect;

    fn rs(sql: &str) -> String {
        tr(sql, TargetDialect::Redshift)
    }

    /// SqlRender's `FLOAT(@s)` → `FLOAT` (csv row 436), also for an unrendered parameter.
    #[test]
    fn redshift_float_precision_parameter() {
        assert_eq!(
            rs("CREATE TABLE t (col FLOAT(@s) NOT NULL)"),
            "CREATE TABLE t (col FLOAT NOT NULL)"
        );
        assert_eq!(
            rs("SELECT CAST(a AS float( @p )), 'FLOAT(@s)' FROM t"),
            "SELECT CAST(a AS FLOAT), 'FLOAT(@s)' FROM t"
        );
        assert_eq!(
            rs("SELECT CAST(a AS FLOAT(53)) FROM t"),
            "SELECT CAST(a AS FLOAT) FROM t"
        );
    }

    #[test]
    fn redshift_distkey_hint() {
        // test-translate-redshift:8, :10, :148 and :149, up to spaces.
        assert_eq!(
            rs("--HINT DISTRIBUTE_ON_KEY(row_id)\nCREATE TABLE my_table (row_id INT);"),
            "--HINT DISTRIBUTE_ON_KEY(row_id)\nCREATE TABLE my_table (row_id INT)\nDISTKEY(row_id);"
        );
        assert_eq!(
            rs("--HINT DISTRIBUTE_ON_RANDOM\nCREATE TABLE my_table (row_id INT);"),
            "--HINT DISTRIBUTE_ON_RANDOM\nCREATE TABLE my_table (row_id INT)\nDISTSTYLE EVEN;"
        );
        assert_eq!(
            rs(
                "--HINT DISTRIBUTE_ON_KEY(row_id) SORT_ON_KEY(INTERLEAVED:start_date)\n\
                CREATE TABLE cdm.my_table (row_id INT, start_date DATE);"
            ),
            "--HINT DISTRIBUTE_ON_KEY(row_id) SORT_ON_KEY(INTERLEAVED:start_date)\n\
             CREATE TABLE cdm.my_table (row_id INT, start_date DATE)\n\
             DISTKEY(row_id)\nINTERLEAVED SORTKEY(start_date);"
        );
        // test-translate-redshift:7 and :147: SELECT INTO keeps the hints.
        assert_eq!(
            rs("--HINT DISTRIBUTE_ON_KEY(row_id)\nSELECT * INTO #my_table FROM other_table;"),
            "--HINT DISTRIBUTE_ON_KEY(row_id)\nCREATE TABLE #my_table\nDISTKEY(row_id)\nAS\nSELECT\n*\nFROM\nother_table;"
        );
        assert_eq!(
            rs("--HINT SORT_ON_KEY(:start_date, end_date)\nSELECT * INTO #my_table FROM other_table;"),
            "--HINT SORT_ON_KEY(:start_date, end_date)\nCREATE TABLE #my_table\n SORTKEY(start_date, end_date)\nAS\nSELECT\n*\nFROM\nother_table;"
        );
    }

    #[test]
    fn create_table_picks_a_distribution_key() {
        assert_eq!(
            rs("CREATE TABLE t (a INT, subject_id INT);"),
            "CREATE TABLE t (a INT, subject_id INT)\nDISTKEY(subject_id);"
        );
        assert_eq!(
            rs("CREATE TABLE t (a DATETIME, b MONEY, c UNIQUEIDENTIFIER, d TEXT);"),
            "CREATE TABLE t (a TIMESTAMP, b DECIMAL(19, 4), c CHAR(36), d VARCHAR(MAX))\nDISTSTYLE ALL;"
        );
        // SqlRender only distributes statements that end in `;`.
        assert_eq!(
            rs("CREATE TABLE t (a INT, subject_id INT)"),
            "CREATE TABLE t (a INT, subject_id INT)"
        );
    }

    #[test]
    fn select_into_becomes_create_table_as() {
        assert_eq!(
            rs("SELECT person_id, a INTO #t FROM p;"),
            "CREATE TABLE #t\nDISTKEY(person_id)\nAS\nSELECT\nperson_id, a\nFROM\np;"
        );
        assert_eq!(
            rs("SELECT 1 AS a INTO #t;"),
            "CREATE TABLE #t DISTSTYLE ALL\nAS\nSELECT\n1 AS a;"
        );
        assert_eq!(
            rs("WITH c AS (SELECT a FROM x) SELECT a INTO t FROM c;"),
            "CREATE TABLE t DISTSTYLE ALL\nAS\nWITH\nc\nAS\n(SELECT a FROM x)\nSELECT\na\nFROM\nc;"
        );
        assert_eq!(
            rs("SELECT a INTO t FROM p"),
            "CREATE TABLE t AS SELECT a FROM p"
        );
    }

    #[test]
    fn indexes_become_comments() {
        assert_eq!(
            rs("CREATE INDEX i ON #t (a);"),
            "-- redshift does not support indexes;"
        );
        assert_eq!(
            rs("DROP INDEX i ON #t;"),
            "-- redshift does not support indexes;"
        );
    }

    #[test]
    fn temp_tables_keep_their_hash() {
        assert_eq!(
            rs("SELECT * FROM #t JOIN s.p ON #t.a = p.a"),
            "SELECT * FROM #t JOIN s.p ON #t.a = p.a"
        );
    }

    #[test]
    fn dates() {
        assert_eq!(
            rs("SELECT DATEADD(dd, 30, d), DATEDIFF(YEAR, a, b), DATEPART(dd, d)"),
            "SELECT DATEADD(day, CAST(30 as int), d), DATEDIFF(YEAR, a, b), DATEPART(day, d)"
        );
        assert_eq!(
            rs("SELECT CAST(a AS DATETIME2), TRY_CAST(b AS INT), CONVERT(DATE, c)"),
            "SELECT CAST(a AS TIMESTAMP), CAST(b AS INT), CAST(c as DATE)"
        );
    }

    #[test]
    fn functions() {
        assert_eq!(
            rs("SELECT EOMONTH(d), GETUTCDATE(), LEN(a), NEWID(), LOG(a, 2), LOG10(a)"),
            "SELECT LAST_DAY(d), CURRENT_TIMESTAMP, CHAR_LENGTH(a), \
             MD5(RANDOM()::TEXT || GETDATE()::TEXT), \
             (LN(CAST((a) AS REAL)) / LN(CAST((2) AS REAL))), LOG(CAST((a) AS REAL))"
        );
        assert_eq!(rs("SELECT a ^ b FROM c"), "SELECT a # b FROM c");
    }

    #[test]
    fn top_stays_top() {
        assert_eq!(
            rs("SELECT DISTINCT TOP 100 * FROM t"),
            "SELECT TOP 100 DISTINCT * FROM t"
        );
    }

    #[test]
    fn window_frames() {
        assert_eq!(
            rs("SELECT SUM(a) OVER (PARTITION BY b ORDER BY c), \
                ROW_NUMBER() OVER (ORDER BY c ROWS UNBOUNDED PRECEDING) FROM t"),
            "SELECT SUM(a) OVER (PARTITION BY b ORDER BY c ROWS UNBOUNDED PRECEDING), \
             ROW_NUMBER() OVER (ORDER BY c) FROM t"
        );
    }

    #[test]
    fn values_tables_become_unions() {
        assert_eq!(
            rs("SELECT * FROM (VALUES (1, 'a'), (2, 'b')) AS v(x, y)"),
            "SELECT * FROM (SELECT NULL AS x, NULL AS y WHERE (0 = 1) \
             UNION ALL SELECT 1, 'a' UNION ALL SELECT 2, 'b') AS values_table"
        );
    }
}
