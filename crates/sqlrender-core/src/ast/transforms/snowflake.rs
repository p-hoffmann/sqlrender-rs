//! Snowflake. SqlRender writes Snowflake SQL close to T-SQL: Snowflake has `DATEADD`,
//! `DATEDIFF` and `DATEPART` of its own; SqlRender's patterns respell the rest.
//! polyglot's tsql → Snowflake pass does part of that already (`TOP` → `LIMIT`, `HASHBYTES('MD5',
//! a)` → `MD5(a)`, `RAND()` → `RANDOM()`, `CEILING` → `CEIL`, `LOG(a, b)` → `LOG(b, a)`,
//! `COUNT_BIG` → `COUNT`, `NEWID()` → `UUID_STRING()`, `a & b` → `BITAND(a, b)`, `[name]` →
//! `"name"`, `STRING_AGG` → `LISTAGG`); the rules below are the ones it does not do, or does
//! differently from SqlRender.
//!
//! **Temp tables** ([`temp_tables`], source side). Snowflake has session temp tables, but
//! SqlRender still names them as on emulating targets: `#name` → `<schema>.<session id>name`
//! (`<session id>name` without a temp emulation schema), and `CREATE TABLE #t` → `CREATE TEMP
//! TABLE …` ([`statements`]). Only names are touched, never string literals. A column qualifier
//! `#t.a` becomes `<session id>t.a` (Snowflake resolves a qualifier by the table's name).
//!
//! **Functions and types** ([`rewrite`], source side), as SqlRender writes them:
//!
//! | T-SQL | Snowflake |
//! |---|---|
//! | `IIF(c, a, b)` | `CASE WHEN c THEN a ELSE b END` |
//! | `ISNULL(a, b)` | `COALESCE(a, b)` (a written `COALESCE` or `IFNULL` stays as written) |
//! | `ISNUMERIC(a)` | `IS_REAL(TRY_TO_NUMERIC(a))` |
//! | `GETDATE()` | `CURRENT_DATE` |
//! | `CONVERT(VARBINARY, a, 1)` | `CAST(CONCAT('x', a) AS BIT(32))` |
//! | `CONVERT(DATE, a)` | `TO_DATE(a, 'yyyymmdd')` |
//! | `CONVERT(VARCHAR, d, 112)` | `TO_CHAR(d, 'YYYYMMDD')` |
//! | `CAST(s AS DATE)`, `s` a string literal, a `+` concatenation starting or ending in one, or `CONCAT(…)` | `TO_DATE(s, 'YYYYMMDD')` |
//! | `DATEFROMPARTS(y, m, d)` | `TO_DATE(TO_CHAR(y,'FM0000')\|\|'-'\|\|TO_CHAR(m,'FM00')\|\|'-'\|\|TO_CHAR(d,'FM00'), 'YYYY-MM-DD')` |
//! | `DATETIMEFROMPARTS(y, m, d, h, mi, s, ms)` | the same text with ` h:mi:s`, `'YYYY-MM-DD HH24:MI:SS'` (the milliseconds are dropped) |
//! | `YEAR(d)`, `MONTH(d)`, `DAY(d)`, `DATEPART(YEAR\|MONTH\|DAY, d)` | `EXTRACT(YEAR FROM d)`, … |
//! | `EOMONTH(d)` | `last_day(d)` |
//! | `STDEV(a)` / `VAR(a)` | `STDDEV(a)` / `VARIANCE(a)` |
//! | `LOG(a)` | `LN(CAST((a) AS REAL))` |
//! | `LOG10(a)` | `LOG(10, a)` |
//! | `TRY_CAST(a AS t)` | `CAST(a AS t)` |
//! | `CAST(a AS INTEGER)`, `CAST(a AS INT)` (also from `TRY_CAST`) | `TRY_CAST(CAST(a AS TEXT) AS INTEGER)`, `… AS INT)` |
//! | `(a & b)` | `BITAND(a, b)` (the parentheses go, [`spelling`]) |
//! | `(VALUES …) AS drvd(…)` | `(VALUES …) AS values_table(…)` |
//! | `a.dbo.t` | `a.t` |
//!
//! `DATEADD`, `DATEDIFF` and any other `DATEPART` stay as written (Snowflake reads most of
//! T-SQL's date parts and abbreviations; see `date_guard`), except that `DATEADD` / `DATEDIFF`
//! with `m`, `qq`, `ww`, `n`, `ss` or `mcs` get the full name, as in SqlRender's rules.
//! `date_guard` rejects the other abbreviations Snowflake reads differently: `y`, `w`, `m`
//! outside those calls, and `DATEPART`'s weekday.
//!
//! Types keep their written spelling (polyglot's passes turn `FLOAT` and `REAL` into `DOUBLE`,
//! `TIMESTAMP` into `DATETIME2` and `BOOLEAN` into `BIT`), except `DATETIME` / `DATETIME2` →
//! `TIMESTAMP` and `[N]VARCHAR(MAX)` → `TEXT` (SqlRender's rules) and `BIT` → `BOOLEAN`
//! (polyglot's: Snowflake has no `BIT`). `NOW()` stays `NOW()`, as SqlRender leaves it.
//!
//! **Statements** ([`statements`]):
//! - `CREATE [UNIQUE] [CLUSTERED] INDEX …` and `DROP INDEX …` → `-- snowflake does not support
//!   indexes`.
//! - `[WITH …] SELECT … INTO t FROM …;` → `CREATE [TEMP] TABLE t AS …` in SqlRender's layout
//!   ([`select_into`]): `AS` on a line of its own after a temp table or before a `WITH`, then
//!   `SELECT`, the select list and `FROM` on lines of their own. Without a `FROM` (and without
//!   a `WITH`) SqlRender's `SELECT @a INTO @b;` pattern comes first, so even a `#t` becomes a
//!   plain `CREATE TABLE`. A statement without `;` has no SqlRender pattern; it becomes
//!   `CREATE [TEMP] TABLE t AS …` on one line (Snowflake has no `SELECT … INTO`).
//! - `WITH … INSERT INTO t SELECT …` → `INSERT INTO t WITH … SELECT …` (no `unhoist` in the
//!   profile).
//! - `USE s` stays `USE s`; `UPDATE STATISTICS t` is dropped (see `statements::rewrite`).
//! - dbplyr's `a.b.t...1` → `axbxtxxx1` (see `tsql::dbplyr_aliases`).

use super::build::{cast, named_type, paren, pin_to_target, real, string, target_func};
use super::concat::{concatenation, is_concatenation};
use super::functions::case;
use super::statements::{into_as_create_table, leftmost_select};
use super::temp_tables::{is_temp, rename_tables};
use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use polyglot_sql::expressions::{
    AlterTableAction, Cast, Command, CreateTable, DataType, Function, Identifier, Literal, Raw,
    TableRef, WithinGroup,
};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{Dialect, Expression};

const SNOWFLAKE: TargetDialect = TargetDialect::Snowflake;

/// Table property marking a `CREATE TABLE` made from a terminated `SELECT … INTO` (laid out
/// by [`statements`], which removes it).
pub(super) const FROM_SELECT_INTO: &str = "ohdsi:select-into";

/// Name prefix of a one-argument call [`spelling`] prints as `EXTRACT(<rest> FROM arg)`.
pub(super) const EXTRACT_MARK: &str = "ohdsi:extract:";

const NO_INDEXES: &str = "-- snowflake does not support indexes";

/// SqlRender's name for dbplyr's derived `VALUES` table.
const DBPLYR_VALUES: &str = "drvd";

const VALUES_TABLE: &str = "values_table";

// ---------------------------------------------------------------------------------------------
// Source side

/// Before `statements::rewrite`: `[WITH …] SELECT … INTO t` as `CREATE [TEMP] TABLE t AS …`,
/// marked for SqlRender's layout when the statement ends in `;` (see the module docs).
pub(crate) fn select_into(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    if !matches!(
        e,
        Expression::Select(_)
            | Expression::Union(_)
            | Expression::Intersect(_)
            | Expression::Except(_)
    ) {
        return Ok(e);
    }
    Ok(match into_as_create_table(e) {
        Expression::CreateTable(mut ct) => {
            let query = ct.as_select.as_mut();
            let with = query.as_ref().is_some_and(|q| has_with(q));
            let from = query
                .and_then(leftmost_select)
                .is_some_and(|s| s.from.is_some());
            // SqlRender's `SELECT @a INTO @b;` precedes its `SELECT @a INTO #@b;`.
            let plain = ctx.terminated && !from && !with;
            ct.temporary = is_temp(&ct.name.name) && !plain;
            if ctx.terminated {
                ct.with_properties
                    .push((FROM_SELECT_INTO.to_string(), String::new()));
            }
            Expression::CreateTable(ct)
        }
        other => other,
    })
}

fn has_with(q: &Expression) -> bool {
    match q {
        Expression::Select(s) => s.with.is_some(),
        Expression::Union(u) => u.with.is_some(),
        Expression::Intersect(i) => i.with.is_some(),
        Expression::Except(x) => x.with.is_some(),
        _ => false,
    }
}

/// `#name` → `<schema>.<session id>name`; a `CREATE TABLE #t` is temporary (`a.dbo.t` → `a.t`
/// is `statements::drop_dbo`).
pub(crate) fn temp_tables(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    // Mark temp targets first, while the `#` is still there (`select_into` decided its own).
    let e = transform_all(e, &|n| match n {
        Expression::CreateTable(mut c) if !is_from_select_into(&c) => {
            c.temporary |= is_temp(&c.name.name);
            Ok(Expression::CreateTable(c))
        }
        other => Ok(other),
    })?;
    let session = ctx.session_id.as_str();
    let schema = ctx.temp_prefix.strip_suffix('.').filter(|s| !s.is_empty());
    let ident = |i: &mut Identifier| {
        if is_temp(i) {
            i.name = format!("{session}{}", i.name.trim_start_matches('#'));
        }
    };
    let table = |t: &mut TableRef| {
        if is_temp(&t.name) {
            ident(&mut t.name);
            if t.schema.is_none() {
                t.schema = schema.map(Identifier::new);
            }
        }
    };
    let stage = |s: &mut String| {
        if let Some(dot) = s.rfind('.') {
            if s[dot + 1..].starts_with('#') {
                s.replace_range(dot + 1..dot + 2, session);
            }
        }
    };
    rename_tables(e, &table, &ident, &stage)
}

fn is_from_select_into(c: &CreateTable) -> bool {
    c.with_properties.iter().any(|(k, _)| k == FROM_SELECT_INTO)
}

/// The Snowflake function and type rules (see the module docs).
pub(crate) fn rewrite(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    transform_all(e, &|n| {
        Ok(match n {
            Expression::IfFunc(f) => case(f.condition, f.true_value, f.false_value),
            Expression::WithinGroup(w) => within_group(*w),
            Expression::Function(f) => function(*f),
            // polyglot's T-SQL pass would turn a two-argument `COALESCE` (also `IFNULL`) into
            // `ISNULL`, which Snowflake cannot call: `IFNULL` as written, anything else `COALESCE`.
            Expression::Coalesce(c) => {
                let ifnull = c
                    .original_name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case("IFNULL"));
                call(if ifnull { "IFNULL" } else { "COALESCE" }, c.expressions)
            }
            Expression::Year(u) => extract("YEAR", u.this),
            Expression::Month(u) => extract("MONTH", u.this),
            Expression::Day(u) => extract("DAY", u.this),
            // T-SQL `LOG(n)` is the natural log; polyglot parses it as `Ln`.
            Expression::Ln(l) => call("LN", vec![cast(paren(l.this), real())]),
            Expression::TryCast(c) | Expression::Cast(c) => cast_rule(*c),
            Expression::DataType(mut t) => {
                written(&mut t);
                Expression::DataType(t)
            }
            Expression::CreateTable(mut c) => {
                c.columns
                    .iter_mut()
                    .for_each(|col| written(&mut col.data_type));
                Expression::CreateTable(c)
            }
            Expression::AlterTable(mut a) => {
                for action in &mut a.actions {
                    if let AlterTableAction::AddColumn { column, .. } = action {
                        written(&mut column.data_type);
                    }
                }
                Expression::AlterTable(a)
            }
            Expression::Subquery(mut s) => {
                if s.alias
                    .as_ref()
                    .is_some_and(|a| !a.quoted && a.name.eq_ignore_ascii_case(DBPLYR_VALUES))
                    && !s.column_aliases.is_empty()
                {
                    s.alias = Some(Identifier::new(VALUES_TABLE));
                }
                Expression::Subquery(s)
            }
            other => other,
        })
    })
}

/// `STRING_AGG(a, s) WITHIN GROUP (ORDER BY …)` → `LISTAGG(a, s) WITHIN GROUP (ORDER BY …)`.
/// polyglot's tsql → Snowflake pass turns the `STRING_AGG` into `LISTAGG` but drops the
/// ordering (a different, nondeterministic result), so the call is written for Snowflake here
/// and keeps its `WITHIN GROUP`. A `DISTINCT` or filtered `STRING_AGG` is left to polyglot.
fn within_group(mut w: WithinGroup) -> Expression {
    if let Expression::StringAgg(agg) = &w.this {
        if !agg.distinct && agg.filter.is_none() && agg.order_by.is_none() && agg.limit.is_none() {
            let args = std::iter::once(agg.this.clone())
                .chain(agg.separator.clone())
                .collect();
            w.this = call("LISTAGG", args);
        }
    }
    Expression::WithinGroup(Box::new(w))
}

fn call(name: &str, args: Vec<Expression>) -> Expression {
    target_func(SNOWFLAKE, name, args)
}

/// `f` under `name`, its other fields (`DISTINCT`) kept.
fn renamed(mut f: Function, name: &str) -> Expression {
    f.name = name.to_string();
    pin_to_target(&mut f, SNOWFLAKE);
    Expression::Function(Box::new(f))
}

fn function(f: Function) -> Expression {
    let name = f.name.to_ascii_uppercase();
    let a = &f.args;
    match (name.as_str(), a.len()) {
        ("ISNULL", 2) => call("COALESCE", f.args),
        ("ISNUMERIC", 1) => call("IS_REAL", vec![call("TRY_TO_NUMERIC", f.args)]),
        ("GETDATE", 0) => {
            let mut d = call("CURRENT_DATE", vec![]);
            if let Expression::Function(d) = &mut d {
                d.no_parens = true;
            }
            d
        }
        ("EOMONTH", 1) => call("last_day", f.args),
        // Renamed in place, so `DISTINCT` stays (polyglot's `COUNT_BIG` → `COUNT` builds a new
        // call without it).
        ("STDEV", 1) => renamed(f, "STDDEV"),
        ("VAR", 1) => renamed(f, "VARIANCE"),
        ("COUNT_BIG", 1) => renamed(f, "COUNT"),
        ("LOG10", 1) => call("LOG", vec![Expression::number(10), a[0].clone()]),
        ("DATEFROMPARTS", 3) => call("TO_DATE", vec![parts(a, &["-", "-"]), string("YYYY-MM-DD")]),
        ("DATETIMEFROMPARTS", 7) => call(
            "TO_DATE",
            vec![
                parts(&a[..6], &["-", "-", " ", ":", ":"]),
                string("YYYY-MM-DD HH24:MI:SS"),
            ],
        ),
        // polyglot's T-SQL parser reads `DATEPART` as `DATE_PART` with its date part spelled
        // out (`yy` → `YEAR`).
        ("DATEPART" | "DATE_PART", 2) => match date_part(&a[0]) {
            Some(field) => extract(field, a[1].clone()),
            None => call("DATEPART", f.args),
        },
        ("NOW", 0) => Expression::Raw(Raw {
            sql: "NOW()".to_string(),
        }),
        ("CONVERT", 3)
            if matches!(&a[0], Expression::DataType(DataType::VarBinary { .. }))
                && is_number(&a[2], "1") =>
        {
            let text = call("CONCAT", vec![string("x"), a[1].clone()]);
            cast(text, named_type("BIT(32)"))
        }
        ("CONVERT", 3)
            if matches!(
                &a[0],
                Expression::DataType(DataType::VarChar { length: None, .. })
            ) && is_number(&a[2], "112") =>
        {
            call("TO_CHAR", vec![a[1].clone(), string("YYYYMMDD")])
        }
        ("CONVERT", 2) if matches!(&a[0], Expression::DataType(DataType::Date)) => {
            call("TO_DATE", vec![a[1].clone(), string("yyyymmdd")])
        }
        _ => Expression::Function(Box::new(f)),
    }
}

/// `YEAR`, `MONTH` or `DAY` written as a `DATEPART` date part (SqlRender's patterns spell
/// them out; any other part stays a `DATEPART`).
fn date_part(e: &Expression) -> Option<&'static str> {
    match super::build::date_part_word(e)?.as_str() {
        "year" => Some("YEAR"),
        "month" => Some("MONTH"),
        "day" => Some("DAY"),
        _ => None,
    }
}

/// `EXTRACT(field FROM e)`, printed so by [`spelling`] (polyglot turns an `EXTRACT` node
/// into `DATE_PART(field, e)` on Snowflake).
fn extract(field: &str, e: Expression) -> Expression {
    call(&format!("{EXTRACT_MARK}{field}"), vec![e])
}

/// `TO_CHAR(a0,'FM0000')||'<sep>'||TO_CHAR(a1,'FM00')||…`, one separator per later part.
fn parts(a: &[Expression], seps: &[&str]) -> Expression {
    let to_char = |e: &Expression, fmt: &str| call("TO_CHAR", vec![e.clone(), string(fmt)]);
    let mut text = to_char(&a[0], "FM0000");
    for (sep, arg) in seps.iter().zip(&a[1..]) {
        text = concatenation(text, string(sep));
        text = concatenation(text, to_char(arg, "FM00"));
    }
    text
}

/// A cast (a `TRY_CAST` is a plain cast first), by SqlRender's rules: a date string read
/// with `TO_DATE`, a cast to `INTEGER` / `INT` through text with `TRY_CAST`, and the type as
/// written.
fn cast_rule(mut c: Cast) -> Expression {
    if c.to == DataType::Date && is_date_string(&c.this) {
        return call("TO_DATE", vec![c.this, string("YYYYMMDD")]);
    }
    if let DataType::Int {
        length: None,
        integer_spelling,
    } = c.to
    {
        let ty = if integer_spelling { "INTEGER" } else { "int" };
        let text = cast(c.this, named_type("TEXT"));
        let Expression::Cast(mut inner) = cast(text, named_type(ty)) else {
            unreachable!("cast builds a Cast")
        };
        inner.trailing_comments = c.trailing_comments;
        return Expression::TryCast(inner);
    }
    written(&mut c.to);
    // Pinned until `pinned_casts`: polyglot's cross-dialect pass respells named types.
    if matches!(c.to, DataType::Custom { .. }) {
        c.inferred_type = Some(c.to.clone());
    }
    Expression::Cast(Box::new(c))
}

/// A string literal, a `+` concatenation that starts or ends in one, or a `CONCAT` call: the
/// operands of SqlRender's `CAST(… AS DATE)` → `TO_DATE` patterns.
fn is_date_string(e: &Expression) -> bool {
    let literal = |e: &Expression| matches!(e, Expression::Literal(l) if matches!(l.as_ref(), Literal::String(_)));
    let leftmost = |mut e: &Expression| {
        while let Expression::Add(op) = e {
            e = &op.left;
        }
        literal(e)
    };
    match e {
        Expression::Add(op) if is_concatenation(e) => leftmost(&op.left) || literal(&op.right),
        Expression::Function(f) => f.name.eq_ignore_ascii_case("CONCAT"),
        other => literal(other),
    }
}

/// A type as written in the source (see the module docs). polyglot parses `DATETIME` and
/// `DATETIME2` as named types and keeps `INT` / `INTEGER` and `FLOAT` / `REAL` apart.
fn written(t: &mut DataType) {
    let name = match &*t {
        DataType::Boolean | DataType::Bit { length: None } => "BOOLEAN".to_string(),
        DataType::Int {
            length: None,
            integer_spelling: true,
        } => "INTEGER".to_string(),
        DataType::Int {
            length: None,
            integer_spelling: false,
        } => "INT".to_string(),
        DataType::Float {
            precision: None,
            real_spelling: true,
            ..
        } => "REAL".to_string(),
        DataType::Float {
            precision: None, ..
        } => "FLOAT".to_string(),
        DataType::Float {
            precision: Some(p), ..
        } => format!("FLOAT({p})"),
        DataType::Double { .. } => "DOUBLE".to_string(),
        DataType::Decimal {
            precision: None, ..
        } => "DECIMAL".to_string(),
        DataType::Decimal {
            precision: Some(p),
            scale: None,
        } => format!("DECIMAL({p})"),
        DataType::Decimal {
            precision: Some(p),
            scale: Some(s),
        } => format!("DECIMAL({p}, {s})"),
        DataType::Timestamp {
            timezone: false,
            precision: None,
        } => "TIMESTAMP".to_string(),
        ty if super::types::is_varchar_max(ty) => "TEXT".to_string(),
        DataType::Custom { name } => {
            let upper = name.to_ascii_uppercase();
            if upper == "DATETIME" {
                "TIMESTAMP".to_string()
            } else if let Some(rest) = upper.strip_prefix("DATETIME2") {
                format!("TIMESTAMP{rest}")
            } else {
                return;
            }
        }
        _ => return,
    };
    *t = named_type(&name);
}

fn is_number(e: &Expression, n: &str) -> bool {
    matches!(e, Expression::Literal(l) if matches!(l.as_ref(), Literal::Number(v) if v == n))
}

// ---------------------------------------------------------------------------------------------
// Pre-target

/// A cast with a pinned type name (`build::cast`, [`cast_rule`]) gets it back before
/// polyglot's Snowflake transform, which drops the pin: polyglot's tsql → Snowflake pass turns
/// a named `REAL` into `DOUBLE`.
pub(crate) fn pinned_casts(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    transform_all(e, &|n| {
        Ok(match n {
            Expression::Cast(mut c) => {
                if let Some(pinned @ DataType::Custom { .. }) = &c.inferred_type {
                    c.to = pinned.clone();
                }
                Expression::Cast(c)
            }
            other => other,
        })
    })
}

// ---------------------------------------------------------------------------------------------
// Target side

/// `(a & b)` → `BITAND(a, b)` without the parentheses SqlRender's pattern consumes;
/// `EXTRACT` from its marker call (see [`extract`]).
pub(crate) fn spelling(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let writer = crate::ast::polyglot_target(ctx.target, true);
    let d = Dialect::get_by_name(writer).ok_or_else(|| {
        polyglot_sql::Error::Internal(format!("dialect {writer} is not registered"))
    })?;
    transform_all(e, &|n| {
        Ok(match n {
            Expression::Function(f) if f.name.starts_with(EXTRACT_MARK) && f.args.len() == 1 => {
                let arg = d.generate(&f.args[0])?;
                Expression::Raw(Raw {
                    sql: format!("EXTRACT({} FROM {arg})", &f.name[EXTRACT_MARK.len()..]),
                })
            }
            Expression::Paren(p) if is_bitand(&p.this) && p.trailing_comments.is_empty() => p.this,
            other => other,
        })
    })
}

fn is_bitand(e: &Expression) -> bool {
    matches!(e, Expression::BitwiseAnd(_))
        || matches!(e, Expression::Function(f) if f.name.eq_ignore_ascii_case("BITAND"))
}

/// Last target pass: the statement-level rules (see the module docs). A statement SqlRender
/// writes in a shape polyglot has no node for becomes a `Command` printed from the
/// translated nodes by the write dialect's generator.
pub(crate) fn statements(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let writer = crate::ast::polyglot_target(ctx.target, true);
    let d = Dialect::get_by_name(writer).ok_or_else(|| {
        polyglot_sql::Error::Internal(format!("dialect {writer} is not registered"))
    })?;
    let command = |text: String| Ok(Expression::Command(Box::new(Command { this: text })));
    match e {
        Expression::CreateIndex(_) | Expression::DropIndex(_) => command(NO_INDEXES.to_string()),
        Expression::CreateTable(mut ct) => {
            let laid_out = take_property(&mut ct, FROM_SELECT_INTO);
            let temp = std::mem::take(&mut ct.temporary);
            let head = if temp {
                "CREATE TEMP TABLE"
            } else {
                "CREATE TABLE"
            };
            match ct.as_select.take() {
                Some(query) if laid_out => {
                    let name = d.generate(&Expression::Table(Box::new(ct.name.clone())))?;
                    let body = super::tsql::select_layout(&query, &d)?;
                    let sep = if temp || has_with(&query) {
                        "\nAS\n"
                    } else {
                        " AS\n"
                    };
                    command(format!("{head} {name}{sep}{body}"))
                }
                query => {
                    ct.as_select = query;
                    if !temp {
                        return Ok(Expression::CreateTable(ct));
                    }
                    let text = d.generate(&Expression::CreateTable(ct))?;
                    match text.strip_prefix("CREATE TABLE") {
                        Some(rest) => command(format!("{head}{rest}")),
                        None => Err(polyglot_sql::Error::Internal(format!(
                            "unexpected CREATE TABLE text: {text}"
                        ))),
                    }
                }
            }
        }
        other => Ok(other),
    }
}

fn take_property(ct: &mut CreateTable, name: &str) -> bool {
    let before = ct.with_properties.len();
    ct.with_properties.retain(|(k, _)| k != name);
    ct.with_properties.len() != before
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::tr;
    use crate::dialect::TargetDialect;
    use crate::TranslateOptions;

    fn sf(sql: &str) -> String {
        tr(sql, TargetDialect::Snowflake)
    }

    /// With a temp emulation schema, as SqlRender's pattern fixtures run.
    fn sf_schema(sql: &str) -> String {
        let opts = TranslateOptions {
            temp_emulation_schema: Some("temp_schema".into()),
            session_id: Some("abcdefgh".into()),
        };
        crate::translate::translate_any_target(sql, TargetDialect::Snowflake, &opts).unwrap()
    }

    #[test]
    fn temp_tables_get_the_session_prefix() {
        assert_eq!(
            sf_schema("CREATE TABLE #c2 (c1 INT);"),
            "CREATE TEMP TABLE temp_schema.abcdefghc2 (c1 INT);"
        );
        assert_eq!(
            sf("SELECT #t.a FROM #t JOIN s.p ON #t.a = p.a"),
            "SELECT abcdefght.a FROM abcdefght JOIN s.p ON abcdefght.a = p.a"
        );
        assert_eq!(
            sf_schema("IF OBJECT_ID('tempdb..#c1', 'U') IS NOT NULL DROP TABLE #c1;"),
            "DROP TABLE IF EXISTS temp_schema.abcdefghc1;"
        );
        assert_eq!(sf("SELECT '#x' FROM #t"), "SELECT '#x' FROM abcdefght");
    }

    #[test]
    fn select_into_becomes_create_table_as() {
        assert_eq!(
            sf_schema("SELECT c1 INTO #c2 FROM t1;"),
            "CREATE TEMP TABLE temp_schema.abcdefghc2\nAS\nSELECT\nc1\nFROM\nt1;"
        );
        assert_eq!(
            sf("SELECT c1 INTO t1 FROM t2;"),
            "CREATE TABLE t1 AS\nSELECT\nc1\nFROM\nt2;"
        );
        assert_eq!(sf("SELECT c1 INTO t1;"), "CREATE TABLE t1 AS\nSELECT\nc1;");
        // SqlRender's `SELECT @a INTO @b;` comes first: no `TEMP` without a `FROM`.
        assert_eq!(
            sf("SELECT c1 INTO #c2;"),
            "CREATE TABLE abcdefghc2 AS\nSELECT\nc1;"
        );
        assert_eq!(
            sf("WITH c1 AS (SELECT c1 FROM t1) SELECT c2 INTO #c3 FROM t1;"),
            "CREATE TEMP TABLE abcdefghc3\nAS\nWITH c1 AS (SELECT c1 FROM t1) SELECT\nc2\nFROM\nt1;"
        );
        assert_eq!(
            sf("WITH c1 AS (SELECT c1 FROM t1) SELECT c2 INTO c3 FROM t1;"),
            "CREATE TABLE c3\nAS\nWITH c1 AS (SELECT c1 FROM t1) SELECT\nc2\nFROM\nt1;"
        );
        // Without the `;` SqlRender has no pattern; Snowflake has no `SELECT … INTO`.
        assert_eq!(
            sf("SELECT a INTO #t FROM b"),
            "CREATE TEMP TABLE abcdefght AS SELECT a FROM b"
        );
    }

    #[test]
    fn statements() {
        assert_eq!(
            sf("CREATE CLUSTERED INDEX i ON #t (a, b);"),
            "-- snowflake does not support indexes;"
        );
        assert_eq!(
            sf("DROP INDEX IF EXISTS i ON s.t;"),
            "-- snowflake does not support indexes;"
        );
        assert_eq!(sf("UPDATE STATISTICS c1;"), "");
        assert_eq!(
            sf("SELECT 1;\nUPDATE STATISTICS c1;\nSELECT 2;"),
            "SELECT 1;\nSELECT 2;"
        );
        assert_eq!(sf("USE vocabulary;"), "USE vocabulary;");
        assert_eq!(
            sf("WITH a AS (SELECT * FROM b) INSERT INTO c SELECT * FROM a;"),
            "INSERT INTO c WITH a AS (SELECT * FROM b) SELECT * FROM a;"
        );
        assert_eq!(
            sf("SELECT TOP 10 * FROM t WHERE a = b;"),
            "SELECT * FROM t WHERE a = b LIMIT 10;"
        );
        assert_eq!(
            sf("SELECT a FROM cdm.dbo.person"),
            "SELECT a FROM cdm.person"
        );
        assert_eq!(
            sf("SELECT x FROM a.b.my_table...1;"),
            "SELECT x FROM axbxmy_tablexxx1;"
        );
    }

    #[test]
    fn types_as_written() {
        assert_eq!(
            sf(
                "CREATE TABLE a (c1 BOOLEAN, c2 DECIMAL, c3 DOUBLE, c4 FLOAT, c5 REAL, \
                c6 TIMESTAMP, c7 DATETIME, c8 DATETIME2, c9 INTEGER, c10 INT, c11 VARCHAR(MAX), \
                c12 STRING, c13 BIT)"
            ),
            "CREATE TABLE a (c1 BOOLEAN, c2 DECIMAL, c3 DOUBLE, c4 FLOAT, c5 REAL, \
             c6 TIMESTAMP, c7 TIMESTAMP, c8 TIMESTAMP, c9 INTEGER, c10 INT, c11 TEXT, \
             c12 STRING, c13 BOOLEAN)"
        );
        assert_eq!(
            sf("CREATE TABLE a (c1 TIMESTAMP DEFAULT NOW())"),
            "CREATE TABLE a (c1 TIMESTAMP DEFAULT NOW())"
        );
        assert_eq!(
            sf("SELECT TRY_CAST(a AS VARCHAR(MAX)), TRY_CAST(b AS FLOAT), CAST(c AS DATETIME)"),
            "SELECT CAST(a AS TEXT), CAST(b AS FLOAT), CAST(c AS TIMESTAMP)"
        );
        assert_eq!(
            sf("SELECT CAST(a AS INTEGER), CAST(b AS int), TRY_CAST(c AS INT)"),
            "SELECT TRY_CAST(CAST(a AS TEXT) AS INTEGER), TRY_CAST(CAST(b AS TEXT) AS int), \
             TRY_CAST(CAST(c AS TEXT) AS int)"
        );
    }

    #[test]
    fn dates() {
        assert_eq!(
            sf("SELECT DATEADD(dd, 1, a), DATEDIFF(mm, a, b), DATEPART(yy, a), GETDATE()"),
            "SELECT DATEADD(dd, 1, a), DATEDIFF(mm, a, b), EXTRACT(YEAR FROM a), CURRENT_DATE"
        );
        assert_eq!(
            sf("SELECT YEAR(a), MONTH(a), DAY(a), DATEPART(year, a), DATEPART(MONTH, a), EOMONTH(a)"),
            "SELECT EXTRACT(YEAR FROM a), EXTRACT(MONTH FROM a), EXTRACT(DAY FROM a), \
             EXTRACT(YEAR FROM a), EXTRACT(MONTH FROM a), last_day(a)"
        );
        assert_eq!(
            sf("SELECT CONVERT(DATE, a), CONVERT(VARCHAR, a, 112), CAST('20200101' AS DATE), \
                CAST(a + '01' AS DATE), CAST(CONCAT(a) AS DATE), CAST(a AS DATE)"),
            "SELECT TO_DATE(a, 'yyyymmdd'), TO_CHAR(a, 'YYYYMMDD'), TO_DATE('20200101', 'YYYYMMDD'), \
             TO_DATE(a || '01', 'YYYYMMDD'), TO_DATE(CONCAT(a), 'YYYYMMDD'), CAST(a AS DATE)"
        );
        assert_eq!(
            sf("SELECT DATEFROMPARTS(y, m, d)"),
            "SELECT TO_DATE(TO_CHAR(y, 'FM0000') || '-' || TO_CHAR(m, 'FM00') || '-' || \
             TO_CHAR(d, 'FM00'), 'YYYY-MM-DD')"
        );
        assert_eq!(
            sf("SELECT DATETIMEFROMPARTS(y, m, d, h, mi, s, ms)"),
            "SELECT TO_DATE(TO_CHAR(y, 'FM0000') || '-' || TO_CHAR(m, 'FM00') || '-' || \
             TO_CHAR(d, 'FM00') || ' ' || TO_CHAR(h, 'FM00') || ':' || TO_CHAR(mi, 'FM00') || ':' || \
             TO_CHAR(s, 'FM00'), 'YYYY-MM-DD HH24:MI:SS')"
        );
    }

    #[test]
    fn functions() {
        assert_eq!(
            sf("SELECT IIF(a = 1, b, c), ISNULL(a, b), ISNUMERIC(a), STDEV(a), VAR(a)"),
            "SELECT CASE WHEN a = 1 THEN b ELSE c END, COALESCE(a, b), IS_REAL(TRY_TO_NUMERIC(a)), \
             STDDEV(a), VARIANCE(a)"
        );
        assert_eq!(
            sf("SELECT LOG(a), LOG(a, b), LOG10(a), CEILING(a), RAND(), NEWID(), COUNT_BIG(a)"),
            "SELECT LN(CAST((a) AS REAL)), LOG(b, a), LOG(10, a), CEIL(a), RANDOM(), UUID_STRING(), \
             COUNT(a)"
        );
        assert_eq!(
            sf("SELECT HASHBYTES('MD5', a), CONVERT(VARBINARY, a, 1), 'a' + b"),
            "SELECT MD5(a), CAST(CONCAT('x', a) AS BIT(32)), 'a' || b"
        );
        assert_eq!(
            sf("SELECT ((a+b) & c/123) FROM t;"),
            "SELECT BITAND((a + b), c / 123) FROM t;"
        );
        assert_eq!(
            sf("SELECT * FROM (VALUES ('A', 1.0)) AS drvd(name, speed);"),
            "SELECT * FROM (VALUES ('A', 1.0)) AS values_table(name, speed);"
        );
    }

    /// A written `COALESCE` stays `COALESCE` (Snowflake has no `ISNULL`), with any number of
    /// arguments.
    #[test]
    fn coalesce_is_not_isnull() {
        assert_eq!(
            sf("SELECT COALESCE(x, 0), COALESCE(12, y), ISNULL(a, b), COALESCE(a, b, c) FROM t"),
            "SELECT COALESCE(x, 0), COALESCE(12, y), COALESCE(a, b), COALESCE(a, b, c) FROM t"
        );
        let out = sf("SELECT CASE WHEN COALESCE(a, 0) > 1 THEN coalesce(b, c) END FROM t");
        assert!(!out.to_ascii_uppercase().contains("ISNULL"), "{out}");
    }

    #[test]
    fn string_agg_keeps_its_ordering() {
        assert_eq!(
            sf("SELECT STRING_AGG(a, ',') WITHIN GROUP (ORDER BY a DESC) FROM t"),
            "SELECT LISTAGG(a, ',') WITHIN GROUP (ORDER BY a DESC) FROM t"
        );
        assert_eq!(
            sf("SELECT STRING_AGG(ISNULL(a, 'x') + 'y', ',') WITHIN GROUP (ORDER BY b) FROM t"),
            "SELECT LISTAGG(COALESCE(a, 'x') || 'y', ',') WITHIN GROUP (ORDER BY b) FROM t"
        );
        assert_eq!(
            sf("SELECT STRING_AGG(a, ',') FROM t"),
            "SELECT LISTAGG(a, ',') FROM t"
        );
    }
}
