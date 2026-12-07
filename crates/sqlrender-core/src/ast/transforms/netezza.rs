//! Netezza. SqlRender writes Netezza SQL by text replacement with its netezza rows of
//! `replacementPatterns.csv`. Netezza is PostgreSQL-derived and is written through polyglot's
//! PostgreSQL (`ohdsi-netezza`), but SqlRender's netezza rows are not its postgresql rows, so
//! every rule here is Netezza's own; only passes whose result SqlRender's netezza rows share
//! are shared (`.dbo.`, `USE`, `PRIMARY KEY NONCLUSTERED`, `WITH … INSERT INTO`, the `+`
//! concatenation, `TOP`).
//!
//! **Temp tables** are Netezza's own (`TempStrategy::Native`): SqlRender's `#` → `` row drops
//! every `#`, so `#t` and `##t` are `t`, also as a column qualifier and after `@schema.`, and
//! the temp emulation schema is not used. `CREATE TABLE #t (…)` → `CREATE TEMP TABLE t (…)`,
//! `SELECT … INTO #t` → `CREATE TEMP TABLE t\nAS\n…`.
//!
//! **Functions and types** ([`rewrite`], source side), as SqlRender writes them:
//!
//! | T-SQL | Netezza |
//! |---|---|
//! | `TRY_CAST(a AS t)` | `CAST(a AS t)` |
//! | `IIF(c, a, b)` | `CASE WHEN c THEN a ELSE b END` |
//! | `ROUND(a, b)` | `ROUND(CAST(a AS NUMERIC),b)` |
//! | `CAST('x' AS DATE)`, `CAST('x' + … AS DATE)`, `CAST(a + 'x' AS DATE)`, `CAST(CONCAT(…) AS DATE)` | `TO_DATE(…, 'yyyymmdd')` |
//! | `CAST(a AS INT)` / `CAST(a AS VARCHAR)` | `CAST(a AS INTEGER)` / `CAST(a AS VARCHAR(1000))` |
//! | `CONVERT(VARCHAR, d, 112)` | `TO_CHAR(d, 'YYYYMMDD')` |
//! | `DATEADD(d\|dd\|day, n, d)` | `(d + n)` |
//! | `DATEADD(m\|mm\|month, n, d)` / `DATEADD(yy\|yyyy\|year, n, d)` | `CAST((d + n*INTERVAL'1 month') AS DATE)` / `… '1 year' …` |
//! | `DATEDIFF(d\|dd\|day, s, e)` | `(CAST(e AS DATE) - CAST(s AS DATE))` |
//! | `DATEDIFF(yy\|yyyy\|year, s, e)` | `(DATE_PART('YEAR', CAST(e AS DATE)) - DATE_PART('YEAR', CAST(s AS DATE)))` |
//! | `DATEDIFF(m\|mm\|month, s, e)` | `MONTHS_BETWEEN(CAST(e AS DATE), CAST(s AS DATE))` |
//! | `GETDATE()` | `CURRENT_DATE` |
//! | `YEAR(d)` / `MONTH(d)` / `DAY(d)` | `DATE_PART('YEAR', d)` / … |
//! | `DATEPART(year \| month \| day, d)` | `DATEPART('YEAR', d)` / … |
//! | `STDEV` / `COUNT_BIG` / `LEN` / `POWER` / `EOMONTH` / `ROWCOUNT()` | `STDDEV` / `COUNT` / `CHAR_LENGTH` / `POW` / `LAST_DAY` / `ROW_NUMBER()` (`DISTINCT` kept) |
//! | `LOG(a, b)` / `LOG(a)` / `LOG10(a)` | `(LN(a)/LN(b))` / `LN(a)` / `LOG(a)` |
//! | `ISNULL(a, b)` | `COALESCE(a, b)` |
//! | `LEFT(s, n)` / `RIGHT(s, n)` | `SUBSTR(s, 1, n)` / `SUBSTR(s, LENGTH(s)-n+1, n)` |
//! | `CONCAT(a, b, …)` (two or more) | `a \|\| b \|\| …` |
//! | `DATEFROMPARTS(y, m, d)` | `TO_DATE(TO_CHAR(y,'0000')\|\|'-'\|\|TO_CHAR(m,'00')\|\|'-'\|\|TO_CHAR(d,'00'), 'YYYY-MM-DD')` |
//! | `DATETIMEFROMPARTS(y, m, d, h, mi, s, ms)` | the same with the time, `'YYYY-MM-DD HH24:MI:SS'` |
//! | `ISNUMERIC(a)` | `CASE WHEN translate(a,'0123456789','') in ('','.','-','-.') THEN 1 ELSE 0 END` ([`spelling`]) |
//! | `HASHBYTES('MD5', a)` / `CONVERT(VARBINARY, a, 1)` / `RAND()` | `hash(a)` / `hex_to_binary(a)` / `RANDOM()` |
//! | `FLOAT` / `DATETIME`, `DATETIME2` / `VARCHAR(MAX)` | `FLOAT(6)` / `TIMESTAMP` / `VARCHAR(1000)`; other types as written |
//!
//! Every other call (`NEWID()`, `CHARINDEX`, `SQUARE`, `CEILING`, `VAR`, …) and type (`BIT`,
//! `NVARCHAR`, `TEXT`, `TINYINT`, …) stays as written: SqlRender has no netezza row for it.
//! A `+` next to a string is `||` (`concat`, SqlRender's `+ '@a'`, `'@a' +` and `CAST(@a AS
//! varchar(@b)) +` rows; also next to a cast to `NVARCHAR`, `CHAR` or `TEXT`, which SqlRender
//! leaves a `+` that Netezza rejects on strings).
//!
//! Other date parts, `DATEDIFF_BIG`, other `DATEPART`s and every other date `CONVERT` stay as
//! written (`date_guard`), so they fail on Netezza, as SqlRender's output does.
//!
//! **Statements** ([`statements`], target side, last), in SqlRender's layout:
//! - `[WITH …] SELECT … INTO [#]t …` → `CREATE [TEMP] TABLE t\nAS\n[WITH …] SELECT\n…\nFROM\n…`.
//! - `CREATE TABLE #t (…)` → `CREATE TEMP TABLE t (…)`.
//! - `CREATE TABLE #t LIKE s` → `CREATE TEMP TABLE t (LIKE s)`, beyond SqlRender, which writes a
//!   permanent `CREATE TABLE t LIKE s`.
//! - `--HINT DISTRIBUTE_ON_KEY(k)` / `--HINT DISTRIBUTE_ON_RANDOM` before a `CREATE TABLE`
//!   (also from `SELECT … INTO`) → `\nDISTRIBUTE ON (k)` / `\nDISTRIBUTE ON RANDOM` after it
//!   (`hints::place`); `SORT_ON_KEY` has no netezza row.
//! - `IF OBJECT_ID('t', 'U') IS NULL CREATE TABLE t (…)` → `CREATE TABLE IF NOT EXISTS t (…)
//!   DISTRIBUTE ON RANDOM`.
//! - `DROP TABLE IF EXISTS t`, `IF OBJECT_ID('t', 'U') IS NOT NULL DROP TABLE t` → `DROP TABLE
//!   t IF EXISTS`.
//! - `CREATE [CLUSTERED] INDEX …`, `DROP INDEX …` → `-- netezza does not support indexes`.
//! - `UPDATE STATISTICS t` → `GENERATE STATISTICS ON t`.
//! - `WITH … INSERT INTO t SELECT …` → `INSERT INTO t WITH … SELECT …`; `USE s` → `SET
//!   search_path TO s`; `SELECT TOP n …` → `SELECT … LIMIT n`.
//! - A name that is a PostgreSQL reserved word (`user`, `column`) stays unquoted, as SqlRender
//!   keeps it; polyglot's PostgreSQL generator quotes it, which on Netezza (unquoted names
//!   fold to upper case) names another table or column ([`unquote_reserved`]).
//! - `ALTER TABLE t ADD a INT, b INT` keeps SqlRender's spelling (no `COLUMN`, one `ADD`).
//!
//! **Beyond SqlRender**, each where SqlRender's text would be invalid on Netezza or would lose
//! what the T-SQL means (pinned by the tests below):
//! - SqlRender's statement rows end in `;`, so it leaves an unterminated `SELECT … INTO`,
//!   `CREATE TABLE #t (…)`, `DROP TABLE IF EXISTS` or `SELECT TOP` as written (`#` dropped):
//!   here they get the same translation as terminated ones, so a temp table stays temporary.
//! - With a distribution hint SqlRender's hint row runs before its `CREATE TABLE #@table`
//!   row, so `CREATE TABLE #t (…)` becomes a permanent `CREATE TABLE t (…)`; here it stays
//!   `CREATE TEMP TABLE t (…)` (the hint's distribution after it).
//! - `IF OBJECT_ID('tempdb..#t', 'U') IS NULL CREATE TABLE #t (…)` → `CREATE TEMP TABLE IF
//!   NOT EXISTS t (…) DISTRIBUTE ON RANDOM`. SqlRender writes `IF OBJECT_ID('tempdb..#t',
//!   'U') IS NULL CREATE TEMP TABLE t (…)`: still temporary, but Netezza has no `IF` statement,
//!   so it is rejected.
//! - A distribution hint only applies to a `CREATE TABLE` (Netezza's `DISTRIBUTE ON` is a
//!   `CREATE TABLE` clause; SqlRender appends it to any statement).
//! - `FLOAT(n)` is `FLOAT(6)` (SqlRender's `FLOAT` row writes `FLOAT(6)(n)`).
//! - `CREATE NONCLUSTERED INDEX` and an index with `INCLUDE` are the comment too (SqlRender
//!   keeps them, and Netezza has no indexes). A `UNIQUE` index stays as written, so it fails
//!   loudly, as SqlRender's does: dropping it would drop the uniqueness it enforces.
//! - SqlRender's text replacement writes `RIGHT(s, a + 1)` as `SUBSTR(s, LENGTH(s)-a+1+1,
//!   a+1)` and `DATEADD(month, a + 1, d)` as `… + a+1*INTERVAL'1 month'`; here the rule is
//!   applied to the tree: `SUBSTR(s, LENGTH(s) - (a + 1) + 1, a + 1)`, `(a + 1) * INTERVAL…`.

use super::build::{
    add, cast, mul, named_type, number, paren, pin_to_target, string, string_value, sub,
    target_func,
};
use super::concat::{concatenation, is_concatenation};
use super::functions::case;
use super::hints::DISTRIBUTION;
use super::impala::{respelled, types_as_written};
use super::shared::{command, has_with, table_name, take_with_property, writer};
use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use polyglot_sql::expressions::{
    AlterTable, AlterTableAction, CreateTable, DataType, DropTable, Function, Identifier, Interval,
    Literal, Raw,
};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{Dialect, DialectType, Expression};

const NETEZZA: TargetDialect = TargetDialect::Netezza;

/// What SqlRender writes for `CREATE INDEX` and `DROP INDEX`.
const NO_INDEXES: &str = "-- netezza does not support indexes";

/// Table property marking a `CREATE TABLE IF NOT EXISTS` made from `IF OBJECT_ID(…) IS NULL
/// CREATE TABLE …` (SqlRender's row adds `DISTRIBUTE ON RANDOM` to that form only);
/// [`statements`] removes it.
pub(super) const FROM_OBJECT_ID: &str = "ohdsi:netezza-object-id";

/// The pinned call [`spelling`] writes as SqlRender's `ISNUMERIC` text.
const ISNUMERIC: &str = "ISNUMERIC";

// ---------------------------------------------------------------------------------------------
// Source side

/// The Netezza function and type rules (see the module docs), in SqlRender's row order where
/// it matters: its `CAST(… AS DATE)` rows run before its date rows, so a cast those write
/// stays a cast.
pub(crate) fn rewrite(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    // `TRY_CAST`, then the cast rows (`CAST(… AS DATE)`, `INT`, `VARCHAR`), on the casts as
    // written.
    let e = transform_all(e, &|n| {
        Ok(match n {
            Expression::TryCast(c) => Expression::Cast(c),
            other => other,
        })
    })?;
    let e = transform_all(e, &|n| {
        Ok(match n {
            Expression::Cast(c) if c.to == DataType::Date && is_date_text(&c.this) => {
                call("TO_DATE", vec![c.this, string("yyyymmdd")])
            }
            Expression::Cast(mut c) => {
                cast_type(&mut c.to);
                c.inferred_type = Some(c.to.clone());
                Expression::Cast(c)
            }
            other => other,
        })
    })?;
    let e = transform_all(e, &|n| {
        Ok(match n {
            Expression::IfFunc(f) => case(f.condition, f.true_value, f.false_value),
            Expression::Function(f) => function(*f),
            // T-SQL `LOG(n)` is the natural log; polyglot parses it as `Ln`.
            Expression::Ln(l) => call("LN", vec![l.this]),
            Expression::Log(l) => match l.base {
                Some(base) => paren(Expression::Div(Box::new(
                    polyglot_sql::expressions::BinaryOp::new(
                        call("LN", vec![l.this]),
                        call("LN", vec![base]),
                    ),
                ))),
                None => call("LN", vec![l.this]),
            },
            Expression::Length(u) => call("CHAR_LENGTH", vec![u.this]),
            Expression::Year(u) => date_part("DATE_PART", "YEAR", u.this),
            Expression::Month(u) => date_part("DATE_PART", "MONTH", u.this),
            Expression::Day(u) => date_part("DATE_PART", "DAY", u.this),
            Expression::Rand(r) => match r.seed {
                None => call("RANDOM", vec![]),
                // No netezza row: as written (polyglot's PostgreSQL pass drops the seed).
                Some(seed) => call("RAND", vec![*seed]),
            },
            // No netezza row: as written (T-SQL's `CEILING`; polyglot writes `CEIL`).
            Expression::Ceil(c) if c.decimals.is_none() && c.to.is_none() => {
                call("CEILING", vec![c.this])
            }
            other => other,
        })
    })?;
    // Then the type rows, on the types the call rows read as written (`CONVERT(VARBINARY, …)`).
    transform_all(e, &|n| {
        Ok(match n {
            Expression::DataType(mut t) => {
                netezza_type(&mut t);
                Expression::DataType(t)
            }
            Expression::CreateTable(mut c) => {
                c.columns
                    .iter_mut()
                    .for_each(|col| netezza_type(&mut col.data_type));
                if c.if_not_exists && c.object_id_args.is_some() {
                    c.with_properties
                        .push((FROM_OBJECT_ID.to_string(), String::new()));
                }
                Expression::CreateTable(c)
            }
            Expression::AlterTable(mut a) => {
                for action in &mut a.actions {
                    if let AlterTableAction::AddColumn { column, .. } = action {
                        netezza_type(&mut column.data_type);
                    }
                }
                Expression::AlterTable(a)
            }
            other => other,
        })
    })
}

fn call(name: &str, args: Vec<Expression>) -> Expression {
    target_func(NETEZZA, name, args)
}

/// `name` without parentheses (`CURRENT_DATE`).
fn keyword(name: &str) -> Expression {
    let mut f = Function::new(name, vec![]);
    f.no_parens = true;
    pin_to_target(&mut f, NETEZZA);
    Expression::Function(Box::new(f))
}

/// `f` renamed to `name` and written as is for Netezza, keeping its other fields (`DISTINCT`).
fn renamed(mut f: Function, name: &str) -> Expression {
    f.name = name.to_string();
    pin_to_target(&mut f, NETEZZA);
    Expression::Function(Box::new(f))
}

fn function(f: Function) -> Expression {
    let name = f.name.to_ascii_uppercase();
    let a = &f.args;
    match (name.as_str(), a.len()) {
        ("ROUND", 2) => call(
            "ROUND",
            vec![cast(a[0].clone(), named_type("NUMERIC")), a[1].clone()],
        ),
        ("HASHBYTES", 2) if string_value(&a[0]).is_some_and(|s| s.eq_ignore_ascii_case("MD5")) => {
            call("hash", vec![a[1].clone()])
        }
        ("CONVERT", 3)
            if matches!(&a[0], Expression::DataType(DataType::VarBinary { .. }))
                && is_number(&a[2], "1") =>
        {
            call("hex_to_binary", vec![a[1].clone()])
        }
        // `date_guard` leaves only `CONVERT(VARCHAR, d, 112)` (see there).
        ("CONVERT", 3) if is_number(&a[2], "112") => {
            call("TO_CHAR", vec![a[1].clone(), string("YYYYMMDD")])
        }
        ("GETDATE", 0) => keyword("CURRENT_DATE"),
        ("ISNULL", 2) => renamed(f, "COALESCE"),
        ("COUNT_BIG", 1) => renamed(f, "COUNT"),
        ("STDEV", 1) => renamed(f, "STDDEV"),
        ("POWER", 2) => renamed(f, "POW"),
        ("EOMONTH", 1) => renamed(f, "LAST_DAY"),
        ("ROWCOUNT", 0) => renamed(f, "ROW_NUMBER"),
        ("LOG10", 1) => renamed(f, "LOG"),
        ("LEFT", 2) => call("SUBSTR", vec![a[0].clone(), number(1), a[1].clone()]),
        ("RIGHT", 2) => {
            let start = add(
                sub(call("LENGTH", vec![a[0].clone()]), operand(a[1].clone())),
                number(1),
            );
            call("SUBSTR", vec![a[0].clone(), start, a[1].clone()])
        }
        ("CONCAT", n) if n >= 2 => {
            let mut args = f.args.into_iter();
            let first = args.next().unwrap_or_else(|| unreachable!("two or more"));
            args.fold(first, concatenation)
        }
        ("ISNUMERIC", 1) => call(ISNUMERIC, f.args),
        ("DATEFROMPARTS", 3) => from_parts(a, &["-", "-"], "YYYY-MM-DD"),
        ("DATETIMEFROMPARTS", 7) => {
            from_parts(&a[..6], &["-", "-", " ", ":", ":"], "YYYY-MM-DD HH24:MI:SS")
        }
        // `date_guard` leaves only SqlRender's date parts (see there).
        ("DATEADD", 3) => match part(&a[0]) {
            Some(p) => date_add(p, a[1].clone(), a[2].clone()),
            None => Expression::Function(Box::new(f)),
        },
        ("DATEDIFF", 3) => match part(&a[0]) {
            Some(p) => date_diff(p, a[1].clone(), a[2].clone()),
            None => Expression::Function(Box::new(f)),
        },
        // `DATEPART(year | month | day, d)`, which `date_guard` names `DATE_PART`.
        ("DATE_PART", 2) => match part(&a[0]) {
            Some(p) => date_part("DATEPART", p.word(), a[1].clone()),
            None => Expression::Function(Box::new(f)),
        },
        // A call without a netezza row stays as written: polyglot's PostgreSQL pass would
        // respell it (`CHARINDEX` → `STRPOS`, `NEWID` → …).
        _ => {
            let mut f = f;
            pin_to_target(&mut f, NETEZZA);
            Expression::Function(Box::new(f))
        }
    }
}

/// `TO_DATE(TO_CHAR(a0,'0000')||'<sep0>'||TO_CHAR(a1,'00')||…, '<format>')`.
fn from_parts(args: &[Expression], seps: &[&str], format: &str) -> Expression {
    let to_char = |e: &Expression, fmt: &str| call("TO_CHAR", vec![e.clone(), string(fmt)]);
    let mut text = to_char(&args[0], "0000");
    for (sep, arg) in seps.iter().zip(&args[1..]) {
        text = concatenation(text, string(sep));
        text = concatenation(text, to_char(arg, "00"));
    }
    call("TO_DATE", vec![text, string(format)])
}

/// Whether `CAST(x AS DATE)` is one of SqlRender's `CAST('@a' AS DATE)`, `CAST('@a' + @b AS
/// DATE)`, `CAST(@a + '@b' AS DATE)` or `CAST(CONCAT(@a) AS DATE)` rows. `@a` in `@a + '@b'`
/// holds no `+` of its own (SqlRender's match stops at the first `+`).
fn is_date_text(x: &Expression) -> bool {
    match x {
        Expression::Literal(l) => matches!(l.as_ref(), Literal::String(_)),
        Expression::Function(f) => f.name.eq_ignore_ascii_case("CONCAT"),
        Expression::Add(op) if is_concatenation(x) => {
            leftmost_is_string(&op.left)
                || (string_value(&op.right).is_some() && !has_plus(&op.left))
        }
        _ => false,
    }
}

fn leftmost_is_string(e: &Expression) -> bool {
    match e {
        Expression::Add(op) | Expression::Sub(op) => {
            crate::stack::grow(|| leftmost_is_string(&op.left))
        }
        other => string_value(other).is_some(),
    }
}

/// Whether `e` has a `+` outside parentheses.
fn has_plus(e: &Expression) -> bool {
    match e {
        Expression::Add(_) => true,
        Expression::Sub(op) | Expression::Mul(op) | Expression::Div(op) => {
            crate::stack::grow(|| has_plus(&op.left) || has_plus(&op.right))
        }
        _ => false,
    }
}

/// The date parts SqlRender's netezza rules translate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Year,
    Month,
    Day,
}

impl Part {
    fn word(self) -> &'static str {
        match self {
            Part::Year => "YEAR",
            Part::Month => "MONTH",
            Part::Day => "DAY",
        }
    }
}

/// A date part argument (`date_guard` leaves it a `Var`).
fn part(e: &Expression) -> Option<Part> {
    let Expression::Var(v) = e else { return None };
    Some(match v.this.to_ascii_lowercase().as_str() {
        "year" | "yy" | "yyyy" => Part::Year,
        "month" | "mm" | "m" => Part::Month,
        "day" | "dd" | "d" => Part::Day,
        _ => return None,
    })
}

/// `name('<PART>', x)`, printed exactly so (polyglot's PostgreSQL generator writes
/// `DATE_PART` as `EXTRACT`).
fn date_part(name: &str, part: &str, x: Expression) -> Expression {
    super::build::verbatim(NETEZZA, name, vec![string(part), x])
}

fn as_date(e: Expression) -> Expression {
    let mut c = cast(e, DataType::Date);
    if let Expression::Cast(c) = &mut c {
        // Pinned: not one of SqlRender's `CAST(… AS DATE)` rows (see [`rewrite`]).
        c.inferred_type = Some(DataType::Date);
    }
    c
}

/// SqlRender's `DATEADD` rows.
fn date_add(part: Part, n: Expression, d: Expression) -> Expression {
    let interval = |unit: &str| {
        Expression::Interval(Box::new(Interval {
            this: Some(string(&format!("1 {unit}"))),
            unit: None,
        }))
    };
    match part {
        Part::Day => paren(add(d, operand(n))),
        Part::Month | Part::Year => {
            let unit = if part == Part::Month { "month" } else { "year" };
            as_date(paren(add(d, mul(operand(n), interval(unit)))))
        }
    }
}

/// SqlRender's `DATEDIFF` rows.
fn date_diff(part: Part, start: Expression, end: Expression) -> Expression {
    match part {
        Part::Day => paren(sub(as_date(end), as_date(start))),
        Part::Year => paren(sub(
            date_part("DATE_PART", "YEAR", as_date(end)),
            date_part("DATE_PART", "YEAR", as_date(start)),
        )),
        Part::Month => call("MONTHS_BETWEEN", vec![as_date(end), as_date(start)]),
    }
}

/// `n` as an operand of `*`, `+` or `-`: parenthesised unless it is a single term.
fn operand(n: Expression) -> Expression {
    match n {
        Expression::Literal(_)
        | Expression::Column(_)
        | Expression::Parameter(_)
        | Expression::Function(_)
        | Expression::Paren(_) => n,
        other => paren(other),
    }
}

fn is_number(e: &Expression, n: &str) -> bool {
    matches!(e, Expression::Literal(l) if matches!(l.as_ref(), Literal::Number(v) if v == n))
}

/// SqlRender's cast rows: `CAST(a AS INT)` → `INTEGER`, `CAST(a AS VARCHAR)` →
/// `VARCHAR(1000)`, then its type rows ([`netezza_type`]).
fn cast_type(t: &mut DataType) {
    match t {
        DataType::Int {
            length: None,
            integer_spelling: false,
        } => *t = named_type("INTEGER"),
        DataType::VarChar { length: None, .. } if !super::types::is_varchar_max(t) => {
            *t = named_type("VARCHAR(1000)")
        }
        _ => netezza_type(t),
    }
}

/// A type as SqlRender's netezza type rows leave it: `FLOAT[(n)]` → `FLOAT(6)`, `DATETIME`,
/// `DATETIME2[(p)]` → `TIMESTAMP[(p)]`, `VARCHAR(MAX)` → `VARCHAR(1000)`, any other type as
/// written (pinned, so polyglot's PostgreSQL pass cannot respell it).
fn netezza_type(t: &mut DataType) {
    if let Some(name) = written(t) {
        *t = named_type(&name);
    }
}

/// The spelling of `t` after SqlRender's netezza type rows (see [`netezza_type`]).
fn written(t: &DataType) -> Option<String> {
    let len = |l: &Option<u32>| l.map(|n| format!("({n})")).unwrap_or_default();
    Some(match t {
        DataType::Custom { name } => {
            let upper = name.to_ascii_uppercase();
            let word: String = upper
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            match word.as_str() {
                "DATETIME" | "DATETIME2" => format!("TIMESTAMP{}", &name[word.len()..]),
                "FLOAT" => "FLOAT(6)".to_string(),
                _ if upper.replace(' ', "") == "VARCHAR(MAX)" => "VARCHAR(1000)".to_string(),
                _ => name.clone(),
            }
        }
        DataType::VarChar { .. } if super::types::is_varchar_max(t) => {
            return varchar_max_as_written(t)
        }
        DataType::Text => "TEXT".to_string(),
        DataType::Bit { length } => format!("BIT{}", len(length)),
        DataType::Date => "DATE".to_string(),
        DataType::Boolean => "BOOLEAN".to_string(),
        DataType::TinyInt { length } => format!("TINYINT{}", len(length)),
        DataType::SmallInt { length } => format!("SMALLINT{}", len(length)),
        DataType::Int {
            length,
            integer_spelling,
        } => {
            let word = if *integer_spelling { "INTEGER" } else { "INT" };
            format!("{word}{}", len(length))
        }
        DataType::BigInt { length } => format!("BIGINT{}", len(length)),
        DataType::Float {
            real_spelling: true,
            ..
        } => "REAL".to_string(),
        DataType::Float { .. } => "FLOAT(6)".to_string(),
        DataType::Decimal { precision, scale } => match (precision, scale) {
            (Some(p), Some(s)) => format!("DECIMAL({p},{s})"),
            (Some(p), None) => format!("DECIMAL({p})"),
            _ => "DECIMAL".to_string(),
        },
        DataType::Char { length } => format!("CHAR{}", len(length)),
        DataType::VarChar { length, .. } => format!("VARCHAR{}", len(length)),
        ty => {
            let text = polyglot_sql::generate_data_type(ty, DialectType::TSQL).ok()?;
            let upper = text.to_ascii_uppercase();
            let word: String = upper
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            match word.as_str() {
                "DATETIME" | "DATETIME2" => format!("TIMESTAMP{}", &text[word.len()..]),
                "FLOAT" => "FLOAT(6)".to_string(),
                _ => text,
            }
        }
    })
}

/// `VARCHAR(MAX)` → `VARCHAR(1000)`; `NVARCHAR(MAX)` (no netezza row) as written.
fn varchar_max_as_written(t: &DataType) -> Option<String> {
    let text = polyglot_sql::generate_data_type(t, DialectType::TSQL).ok()?;
    Some(if text.to_ascii_uppercase().starts_with("NVARCHAR") {
        text
    } else {
        "VARCHAR(1000)".to_string()
    })
}

// ---------------------------------------------------------------------------------------------
// Target side

/// SqlRender's `ISNUMERIC` text for the pinned call, and a cast's type as written where
/// polyglot's PostgreSQL generator respells it (`NVARCHAR(10)` → `VARCHAR(10)`).
pub(crate) fn spelling(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let d = writer(ctx)?;
    transform_all(e, &|n| match n {
        Expression::Cast(c) if respelled(&c.to, &d)? => {
            let DataType::Custom { name } = &c.to else {
                unreachable!("checked by respelled")
            };
            Ok(Expression::Raw(Raw {
                sql: format!("CAST({} AS {name})", d.generate(&c.this)?),
            }))
        }
        Expression::Function(f) if f.name == ISNUMERIC && f.args.len() == 1 => {
            let x = d.generate(&f.args[0])?;
            Ok(Expression::Raw(Raw {
                sql: format!(
                    "CASE WHEN translate({x},'0123456789','') in ('','.','-','-.') THEN 1 \
                     ELSE 0 END"
                ),
            }))
        }
        other => Ok(other),
    })
}

/// `sql` with each name polyglot's PostgreSQL generator quoted because it is a PostgreSQL
/// reserved word (`column`, `user`, `some`) unquoted again, as SqlRender keeps it. Quoted, it
/// would name another table or column on Netezza, which folds unquoted names to upper case
/// (`user` is `USER`, `"user"` is `user`).
///
/// Quoting is decided per name: polyglot keeps a quoted name's case and quotes it in the
/// output too, so a quoted `"x"` in the output was quoted in the input exactly when the
/// statement `written` quotes the name `x` (`"x"` or `[x]`, outside string literals and
/// comments, compared case-sensitively). Only a statement that writes the same name both bare
/// and quoted, in the same case (`user`, `[user]`), keeps both quoted.
fn unquote_reserved(sql: &str, written: &str, d: &Dialect) -> polyglot_sql::Result<String> {
    let tokens = crate::tokenize::tokenize_sql(sql);
    let mut out = sql.to_string();
    for w in tokens.windows(3).rev() {
        let quoted = w[0].text == "\""
            && !w[0].in_quotes
            && w[2].text == "\""
            && w[1].start == w[0].end
            && w[2].start == w[1].end;
        if !quoted || quoted_in(written, &w[1].text) {
            continue;
        }
        let bare = Identifier::new(w[1].text.clone());
        if d.generate(&Expression::Identifier(bare))? == sql[w[0].start..w[2].end] {
            out.replace_range(w[0].start..w[2].end, &w[1].text);
        }
    }
    Ok(out)
}

/// Whether the T-SQL `sql` quotes the name `name` (`"name"` or `[name]`, exactly that case),
/// outside string literals and comments.
fn quoted_in(sql: &str, name: &str) -> bool {
    let tokens = crate::tokenize::tokenize_sql(sql);
    tokens.windows(3).any(|w| {
        !w[0].in_quotes
            && matches!(
                (w[0].text.as_str(), w[2].text.as_str()),
                ("\"", "\"") | ("[", "]")
            )
            && w[1].start == w[0].end
            && w[2].start == w[1].end
            && w[1].text == name
    })
}

/// Last target pass: the statement-level rules (see the module docs). A statement SqlRender
/// writes in a shape polyglot has no node for becomes a `Command` printed from the translated
/// nodes by the write dialect's generator.
pub(crate) fn statements(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let d = writer(ctx)?;
    let e = statement(e, &d)?;
    let sql = match &e {
        Expression::Command(c) => c.this.clone(),
        other => d.generate(other)?,
    };
    let unquoted = unquote_reserved(&sql, &ctx.statement, &d)?;
    if unquoted == sql {
        return Ok(e);
    }
    command(unquoted)
}

/// The statement-level rules on one statement.
fn statement(e: Expression, d: &Dialect) -> polyglot_sql::Result<Expression> {
    match e {
        Expression::CreateTable(ct) if ct.as_select.is_some() || !ct.columns.is_empty() => {
            command(create_table(*ct, d)?)
        }
        // Any other `CREATE TABLE` (`LIKE`): as written, without the markers, and `TEMP` as
        // in SqlRender's other temp tables.
        Expression::CreateTable(mut ct) => {
            take_with_property(&mut ct, FROM_OBJECT_ID);
            let sql = d.generate(&Expression::CreateTable(ct))?;
            match sql.strip_prefix("CREATE TEMPORARY TABLE ") {
                Some(rest) => command(format!("CREATE TEMP TABLE {rest}")),
                None => command(sql),
            }
        }
        Expression::AlterTable(a) => alter_table(*a, d),
        Expression::DropTable(x) if x.if_exists => command(drop_table(*x, d)?),
        Expression::CreateIndex(c) if !c.unique => command(NO_INDEXES.to_string()),
        Expression::DropIndex(_) => command(NO_INDEXES.to_string()),
        // `UPDATE STATISTICS`, which `statements::rewrite` makes an `ANALYZE`.
        Expression::Analyze(a) => match a.this.as_deref() {
            Some(t) => command(format!("GENERATE STATISTICS ON {}", d.generate(t)?)),
            None => Ok(Expression::Analyze(a)),
        },
        other => Ok(other),
    }
}

/// An `ALTER TABLE`, its types as written. Several added columns share one `ADD`, as
/// SqlRender keeps T-SQL's `ADD a INT, b INT` (polyglot's PostgreSQL generator writes an
/// `ADD` for each). Used by netezza and iris.
pub(super) fn alter_table(a: AlterTable, d: &Dialect) -> polyglot_sql::Result<Expression> {
    let adds_only = a.actions.len() > 1
        && a.actions
            .iter()
            .all(|x| matches!(x, AlterTableAction::AddColumn { .. }));
    if !adds_only {
        return types_as_written(Expression::AlterTable(Box::new(a)), d);
    }
    let text = |x: &AlterTableAction| -> polyglot_sql::Result<String> {
        let mut one = a.clone();
        one.actions = vec![x.clone()];
        Ok(
            match types_as_written(Expression::AlterTable(Box::new(one)), d)? {
                Expression::Command(c) => c.this,
                other => d.generate(&other)?,
            },
        )
    };
    let head = format!("ALTER TABLE {} ADD ", table_name(&a.name, d)?);
    let mut parts = Vec::new();
    for x in &a.actions {
        match text(x)?.strip_prefix(&head) {
            Some(column) => parts.push(column.to_string()),
            None => return types_as_written(Expression::AlterTable(Box::new(a)), d),
        }
    }
    command(format!("{head}{}", parts.join(", ")))
}

/// A hinted `DISTRIBUTION` property (PDW's spelling, see `hints::place`) in Netezza's.
fn distribute_on(property: &str) -> String {
    match property
        .strip_prefix("HASH(")
        .and_then(|k| k.strip_suffix(')'))
    {
        Some(key) => format!("DISTRIBUTE ON ({key})"),
        None => "DISTRIBUTE ON RANDOM".to_string(),
    }
}

/// A `CREATE TABLE` with a column list or a query (see the module docs).
fn create_table(mut ct: CreateTable, d: &Dialect) -> polyglot_sql::Result<String> {
    let hinted = take_with_property(&mut ct, DISTRIBUTION).map(|p| distribute_on(&p));
    let from_object_id = take_with_property(&mut ct, FROM_OBJECT_ID).is_some();
    let temp = if ct.temporary { "TEMP " } else { "" };
    let text = match ct.as_select.take() {
        Some(query) => {
            let name = table_name(&ct.name, d)?;
            let body = if !ct.temporary && !has_from(&query) && !has_with(&query) {
                d.generate(&query)?
            } else {
                super::hive::layout(&query, d)?
            };
            format!("CREATE {temp}TABLE {name}\nAS\n{body}")
        }
        None => {
            let table = match types_as_written(Expression::CreateTable(Box::new(ct)), d)? {
                Expression::Command(c) => c.this,
                other => d.generate(&other)?,
            };
            let table = match table.strip_prefix("CREATE TEMPORARY TABLE ") {
                Some(rest) => format!("CREATE TEMP TABLE {rest}"),
                None => table,
            };
            if from_object_id && hinted.is_none() {
                return Ok(format!("{table} DISTRIBUTE ON RANDOM"));
            }
            table
        }
    };
    Ok(match hinted {
        Some(h) => format!("{text}\n{h}"),
        None => text,
    })
}

fn has_from(q: &Expression) -> bool {
    let mut q = q.clone();
    super::statements::leftmost_select(&mut q).is_some_and(|s| s.from.is_some())
}

/// `DROP TABLE t IF EXISTS`, Netezza's order.
fn drop_table(mut x: DropTable, d: &Dialect) -> polyglot_sql::Result<String> {
    x.if_exists = false;
    let text = d.generate(&Expression::DropTable(Box::new(x)))?;
    Ok(format!("{text} IF EXISTS"))
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::tr;
    use crate::dialect::TargetDialect;

    fn nz(sql: &str) -> String {
        tr(sql, TargetDialect::Netezza)
    }

    /// SqlRender 1.20.0's netezza output for temp tables, up to spaces at line ends: every
    /// `#` dropped, `CREATE TEMP TABLE`, with or without a temp emulation schema (not used).
    #[test]
    fn temp_tables() {
        assert_eq!(
            nz("SELECT #t.a FROM #t JOIN s.p ON #t.a = p.a;"),
            "SELECT t.a FROM t JOIN s.p ON t.a = p.a;"
        );
        assert_eq!(
            nz("CREATE TABLE #t (a INT);"),
            "CREATE TEMP TABLE t (a INT);"
        );
        assert_eq!(
            nz("SELECT a INTO #t FROM s;"),
            "CREATE TEMP TABLE t\nAS\nSELECT\na\nFROM\ns;"
        );
        assert_eq!(nz("SELECT * FROM @schema.#t;"), "SELECT * FROM @schema.t;");
        assert_eq!(nz("DROP TABLE #t;"), "DROP TABLE t;");
        assert_eq!(
            nz("CREATE TABLE ##g (a INT); SELECT ##g.a FROM ##g;"),
            "CREATE TEMP TABLE g (a INT);\nSELECT g.a FROM g;"
        );
        let opts = crate::TranslateOptions {
            temp_emulation_schema: Some("tmp".into()),
            session_id: Some("abcdefgh".into()),
        };
        let with_schema = |sql| {
            crate::translate::translate_any_target(sql, TargetDialect::Netezza, &opts).unwrap()
        };
        assert_eq!(
            with_schema("SELECT #t.a FROM #t JOIN s.p ON #t.a = p.a;"),
            "SELECT t.a FROM t JOIN s.p ON t.a = p.a;"
        );
        assert_eq!(
            with_schema("SELECT a INTO ##g FROM s;"),
            "CREATE TEMP TABLE g\nAS\nSELECT\na\nFROM\ns;"
        );
    }

    /// `CREATE TABLE … LIKE` keeps no marker property, also in its `IF OBJECT_ID … IS NULL`
    /// form.
    #[test]
    fn create_table_like() {
        assert_eq!(
            nz("CREATE TABLE #t LIKE s;"),
            "CREATE TEMP TABLE t (LIKE s);"
        );
        assert_eq!(
            nz("IF OBJECT_ID('tempdb..#t','U') IS NULL CREATE TABLE #t LIKE s;"),
            "CREATE TEMP TABLE IF NOT EXISTS t (LIKE s);"
        );
    }

    /// `SELECT … INTO` and the distribution hints, in SqlRender's layout.
    #[test]
    fn select_into_and_hints() {
        assert_eq!(
            nz("WITH c AS (SELECT a FROM b) SELECT a INTO d FROM c;"),
            "CREATE TABLE d\nAS\nWITH c AS (SELECT a FROM b) SELECT\na\nFROM\nc;"
        );
        assert_eq!(nz("SELECT a INTO b;"), "CREATE TABLE b\nAS\nSELECT a;");
        assert_eq!(
            nz("SELECT a INTO #b;"),
            "CREATE TEMP TABLE b\nAS\nSELECT\na;"
        );
        assert_eq!(
            nz("--HINT DISTRIBUTE_ON_RANDOM\nSELECT a INTO b FROM s;"),
            "--HINT DISTRIBUTE_ON_RANDOM\nCREATE TABLE b\nAS\nSELECT\na\nFROM\ns\n\
             DISTRIBUTE ON RANDOM;"
        );
        assert_eq!(
            nz("--HINT DISTRIBUTE_ON_KEY(a)\nSELECT a INTO #b FROM s;"),
            "--HINT DISTRIBUTE_ON_KEY(a)\nCREATE TEMP TABLE b\nAS\nSELECT\na\nFROM\ns\n\
             DISTRIBUTE ON (a);"
        );
        assert_eq!(
            nz("--HINT DISTRIBUTE_ON_KEY(a)\nCREATE TABLE t (a INT);"),
            "--HINT DISTRIBUTE_ON_KEY(a)\nCREATE TABLE t (a INT)\nDISTRIBUTE ON (a);"
        );
        // SqlRender has no netezza `SORT_ON_KEY` row.
        assert_eq!(
            nz("--HINT SORT_ON_KEY(a)\nCREATE TABLE t (a INT);"),
            "--HINT SORT_ON_KEY(a)\nCREATE TABLE t (a INT);"
        );
    }

    /// Beyond SqlRender (see the module docs): a temp table stays temporary with a hint and
    /// unterminated; a hint applies to a `CREATE TABLE` only.
    #[test]
    fn temp_tables_stay_temporary() {
        // SqlRender: `CREATE TABLE t (a INT)\nDISTRIBUTE ON (a);` (a permanent table).
        assert_eq!(
            nz("--HINT DISTRIBUTE_ON_KEY(a)\nCREATE TABLE #t (a INT);"),
            "--HINT DISTRIBUTE_ON_KEY(a)\nCREATE TEMP TABLE t (a INT)\nDISTRIBUTE ON (a);"
        );
        // SqlRender: `CREATE TABLE t (a INT)` and `SELECT a INTO t FROM b`.
        assert_eq!(nz("CREATE TABLE #t (a INT)"), "CREATE TEMP TABLE t (a INT)");
        assert_eq!(
            nz("SELECT a INTO #t FROM b"),
            "CREATE TEMP TABLE t\nAS\nSELECT\na\nFROM\nb"
        );
        // SqlRender: `IF OBJECT_ID('tempdb..#t', 'U') IS NULL CREATE TEMP TABLE t  (a INT);`,
        // which Netezza rejects (it has no `IF`).
        assert_eq!(
            nz("IF OBJECT_ID('tempdb..#t', 'U') IS NULL CREATE TABLE #t (a INT);"),
            "CREATE TEMP TABLE IF NOT EXISTS t (a INT) DISTRIBUTE ON RANDOM;"
        );
        // SqlRender: `INSERT INTO t SELECT a FROM b\nDISTRIBUTE ON (a);`, which Netezza
        // rejects.
        assert_eq!(
            nz("--HINT DISTRIBUTE_ON_KEY(a)\nINSERT INTO t SELECT a FROM b;"),
            "--HINT DISTRIBUTE_ON_KEY(a)\nINSERT INTO t SELECT a FROM b;"
        );
    }

    #[test]
    fn statements() {
        assert_eq!(
            nz("IF OBJECT_ID('t', 'U') IS NULL CREATE TABLE t (a INT);"),
            "CREATE TABLE IF NOT EXISTS t (a INT) DISTRIBUTE ON RANDOM;"
        );
        // SqlRender's row is for the `IF OBJECT_ID` form only.
        assert_eq!(
            nz("CREATE TABLE IF NOT EXISTS t (a INT);"),
            "CREATE TABLE IF NOT EXISTS t (a INT);"
        );
        assert_eq!(
            nz("IF OBJECT_ID('a.b', 'U') IS NOT NULL DROP TABLE a.b;"),
            "DROP TABLE a.b IF EXISTS;"
        );
        assert_eq!(
            nz("DROP TABLE IF EXISTS #t; DROP TABLE IF EXISTS s.t;"),
            "DROP TABLE t IF EXISTS;\nDROP TABLE s.t IF EXISTS;"
        );
        assert_eq!(
            nz("CREATE CLUSTERED INDEX i ON #t (a); CREATE INDEX i ON t (a); DROP INDEX i ON t;"),
            "-- netezza does not support indexes;\n-- netezza does not support indexes;\n\
             -- netezza does not support indexes;"
        );
        // Beyond SqlRender, which keeps these (Netezza has no indexes); a unique index stays
        // and fails loudly, as in SqlRender.
        assert_eq!(
            nz("CREATE NONCLUSTERED INDEX i ON t (a);"),
            "-- netezza does not support indexes;"
        );
        assert_eq!(
            nz("CREATE UNIQUE INDEX i ON t (a);"),
            "CREATE UNIQUE INDEX i ON t(a);"
        );
        assert_eq!(
            nz("UPDATE STATISTICS s.t; UPDATE STATISTICS #t;"),
            "GENERATE STATISTICS ON s.t;\nGENERATE STATISTICS ON t;"
        );
        assert_eq!(nz("USE cdm;"), "SET search_path TO cdm;");
        assert_eq!(
            nz("WITH c AS (SELECT 1 AS a) INSERT INTO t SELECT a FROM c;"),
            "INSERT INTO t WITH c AS (SELECT 1 AS a) SELECT a FROM c;"
        );
        assert_eq!(
            nz("SELECT TOP 10 a FROM t ORDER BY a;"),
            "SELECT a FROM t ORDER BY a LIMIT 10;"
        );
        assert_eq!(
            nz("SELECT DISTINCT TOP 1 a FROM t;"),
            "SELECT DISTINCT a FROM t LIMIT 1;"
        );
        assert_eq!(nz("ALTER TABLE t ADD a INT;"), "ALTER TABLE t ADD a INT;");
        assert_eq!(
            nz("DELETE FROM #t WHERE a = 1; TRUNCATE TABLE t;"),
            "DELETE FROM t WHERE a = 1;\nTRUNCATE TABLE t;"
        );
    }

    /// The function rows, with `DISTINCT` kept on renamed aggregates; a call without a row
    /// stays as written.
    #[test]
    fn functions() {
        assert_eq!(
            nz(
                "SELECT COUNT_BIG(DISTINCT a), STDEV(DISTINCT b), ISNULL(a, b), LEN(d), \
                POWER(a, 2), EOMONTH(d), RAND() FROM t;"
            ),
            "SELECT COUNT(DISTINCT a), STDDEV(DISTINCT b), COALESCE(a, b), CHAR_LENGTH(d), \
             POW(a, 2), LAST_DAY(d), RANDOM() FROM t;"
        );
        assert_eq!(
            nz(
                "SELECT NEWID(), CHARINDEX('a', b), SQUARE(a), CEILING(a), VAR(a), RAND(5), \
                STRING_AGG(a, ',') FROM t;"
            ),
            "SELECT NEWID(), CHARINDEX('a', b), SQUARE(a), CEILING(a), VAR(a), RAND(5), \
             STRING_AGG(a, ',') FROM t;"
        );
        assert_eq!(
            nz(
                "SELECT LOG(a), LOG(a + 1, 2), LOG10(a), ROUND(a, 2), GETDATE(), \
                IIF(a > 1, 'x', 'y') FROM t;"
            ),
            "SELECT LN(a), (LN(a + 1) / LN(2)), LOG(a), ROUND(CAST(a AS NUMERIC), 2), \
             CURRENT_DATE, CASE WHEN a > 1 THEN 'x' ELSE 'y' END FROM t;"
        );
        assert_eq!(
            nz("SELECT LEFT(x, 4), RIGHT(x, 4), RIGHT(x, a + 1) FROM t;"),
            "SELECT SUBSTR(x, 1, 4), SUBSTR(x, LENGTH(x) - 4 + 1, 4), \
             SUBSTR(x, LENGTH(x) - (a + 1) + 1, a + 1) FROM t;"
        );
        assert_eq!(
            nz("SELECT CONCAT(a, b, c), CONCAT(CONCAT(a, b), c), CONCAT(a) FROM t;"),
            "SELECT a || b || c, a || b || c, CONCAT(a) FROM t;"
        );
        assert_eq!(
            nz(
                "SELECT ISNUMERIC(a + 'x'), HASHBYTES('MD5', a), CONVERT(VARBINARY, a, 1) \
                FROM t;"
            ),
            "SELECT CASE WHEN translate(a || 'x','0123456789','') in ('','.','-','-.') THEN 1 \
             ELSE 0 END, hash(a), hex_to_binary(a) FROM t;"
        );
        assert_eq!(
            nz("SELECT DATEFROMPARTS(y, m, d), DATETIMEFROMPARTS(y, m, d, h, mi, s, 0) FROM t;"),
            "SELECT TO_DATE(TO_CHAR(y, '0000') || '-' || TO_CHAR(m, '00') || '-' || \
             TO_CHAR(d, '00'), 'YYYY-MM-DD'), TO_DATE(TO_CHAR(y, '0000') || '-' || \
             TO_CHAR(m, '00') || '-' || TO_CHAR(d, '00') || ' ' || TO_CHAR(h, '00') || ':' || \
             TO_CHAR(mi, '00') || ':' || TO_CHAR(s, '00'), 'YYYY-MM-DD HH24:MI:SS') FROM t;"
        );
        // `+` next to a string is `||`, also next to an `NVARCHAR` cast (beyond SqlRender).
        assert_eq!(
            nz("SELECT 'a' + c, c + 'b', a + b, CAST(a AS NVARCHAR) + b FROM t;"),
            "SELECT 'a' || c, c || 'b', a + b, CAST(a AS NVARCHAR) || b FROM t;"
        );
    }

    /// A name that is a PostgreSQL reserved word stays unquoted, as SqlRender writes it (table
    /// and column names, definitions and aliases): Netezza folds an unquoted name to upper
    /// case, so `"user"` would be another column.
    #[test]
    fn reserved_words_stay_unquoted() {
        assert_eq!(
            nz("SELECT column, t.some, 'x' AS user FROM t WHERE some = 1 ORDER BY column;"),
            "SELECT column, t.some, 'x' AS user FROM t WHERE some = 1 ORDER BY column;"
        );
        assert_eq!(
            nz("CREATE TABLE user (column INT); INSERT INTO user (column) VALUES (1);"),
            "CREATE TABLE user (column INT);\nINSERT INTO user (column) VALUES (1);"
        );
        // A name the statement quotes stays quoted, everywhere in it; a quote in a string
        // stays.
        assert_eq!(nz("SELECT [user] FROM t;"), "SELECT \"user\" FROM t;");
        // SqlRender 1.20.0: as written (`[User]`, which Netezza rejects; `"User"` is the
        // same name). Quoted names are compared case-sensitively; quotes in a string
        // literal are not names.
        assert_eq!(
            nz("SELECT user, [User] FROM t;"),
            "SELECT user, \"User\" FROM t;"
        );
        assert_eq!(
            nz("SELECT end, [End] FROM t;"),
            "SELECT end, \"End\" FROM t;"
        );
        assert_eq!(
            nz("SELECT user FROM t WHERE x = '\"user\"';"),
            "SELECT user FROM t WHERE x = '\"user\"';"
        );
        assert_eq!(
            nz("SELECT user FROM t WHERE x = '[user]';"),
            "SELECT user FROM t WHERE x = '[user]';"
        );
        // The same name written bare and quoted in the same case: both stay quoted.
        assert_eq!(
            nz("SELECT user, [user] FROM t;"),
            "SELECT \"user\", \"user\" FROM t;"
        );
        assert_eq!(
            nz("SELECT '\"user\"' AS x FROM t;"),
            "SELECT '\"user\"' AS x FROM t;"
        );
    }

    /// Types: SqlRender's rows, every other type as written.
    #[test]
    fn types() {
        assert_eq!(
            nz(
                "SELECT CAST(a AS INT), CAST(b AS INTEGER), CAST(c AS VARCHAR), \
                CAST(d AS VARCHAR(10)), TRY_CAST(e AS INT), CAST(f AS FLOAT), \
                CAST(g AS DATETIME2(6)), CAST(h AS NVARCHAR(10)), CAST(i AS BIT), \
                CAST(j AS TINYINT), CAST(k AS VARCHAR(MAX)), CAST(l AS DATETIME) FROM t;"
            ),
            "SELECT CAST(a AS INTEGER), CAST(b AS INTEGER), CAST(c AS VARCHAR(1000)), \
             CAST(d AS VARCHAR(10)), CAST(e AS INTEGER), CAST(f AS FLOAT(6)), \
             CAST(g AS TIMESTAMP(6)), CAST(h AS NVARCHAR(10)), CAST(i AS BIT), \
             CAST(j AS TINYINT), CAST(k AS VARCHAR(1000)), CAST(l AS TIMESTAMP) FROM t;"
        );
        assert_eq!(
            nz(
                "CREATE TABLE t (a INT NOT NULL, b FLOAT, c DATETIME, d VARCHAR(MAX), e BIT, \
                f TEXT, g NVARCHAR(10), PRIMARY KEY NONCLUSTERED (a));"
            ),
            "CREATE TABLE t (a INT NOT NULL, b FLOAT(6), c TIMESTAMP, d VARCHAR(1000), e BIT, \
             f TEXT, g NVARCHAR(10), PRIMARY KEY (a));"
        );
        assert_eq!(
            nz("ALTER TABLE t ADD a FLOAT, b DATETIME;"),
            "ALTER TABLE t ADD a FLOAT(6), b TIMESTAMP;"
        );
        // Beyond SqlRender, which writes `FLOAT(6)(53)`.
        assert_eq!(
            nz("SELECT CAST(a AS FLOAT(53)) FROM t;"),
            "SELECT CAST(a AS FLOAT(6)) FROM t;"
        );
    }

    #[test]
    fn dates() {
        assert_eq!(
            nz(
                "SELECT DATEADD(dd, 30, d), DATEADD(m, 1, d), DATEADD(yyyy, 1, d), \
                DATEADD(month, a + 1, d) FROM t;"
            ),
            "SELECT (d + 30), CAST((d + 1 * INTERVAL '1 month') AS DATE), \
             CAST((d + 1 * INTERVAL '1 year') AS DATE), \
             CAST((d + (a + 1) * INTERVAL '1 month') AS DATE) FROM t;"
        );
        assert_eq!(
            nz("SELECT DATEDIFF(day, a, b), DATEDIFF(yy, a, b), DATEDIFF(mm, a, b) FROM t;"),
            "SELECT (CAST(b AS DATE) - CAST(a AS DATE)), (DATE_PART('YEAR', CAST(b AS DATE)) - \
             DATE_PART('YEAR', CAST(a AS DATE))), MONTHS_BETWEEN(CAST(b AS DATE), \
             CAST(a AS DATE)) FROM t;"
        );
        assert_eq!(
            nz(
                "SELECT YEAR(d), MONTH(d), DAY(d), DATEPART(year, d), DATEPART(Month, d), \
                DATEPART(yy, d) FROM t;"
            ),
            "SELECT DATE_PART('YEAR', d), DATE_PART('MONTH', d), DATE_PART('DAY', d), \
             DATEPART('YEAR', d), DATEPART('MONTH', d), DATEPART(yy, d) FROM t;"
        );
        // SqlRender's `CAST(… AS DATE)` rows run before its date rows.
        assert_eq!(
            nz(
                "SELECT CAST('20000101' AS DATE), CAST('2000' + a + 'x' AS DATE), \
                CAST(a + '01' AS DATE), CAST(a + b + '01' AS DATE), CAST(CONCAT(a, b) AS DATE), \
                CAST(x AS DATE), DATEDIFF(day, '20000101', b), \
                DATEADD(day, 1, CAST('20000101' AS DATE)) FROM t;"
            ),
            "SELECT TO_DATE('20000101', 'yyyymmdd'), TO_DATE('2000' || a || 'x', 'yyyymmdd'), \
             TO_DATE(a || '01', 'yyyymmdd'), CAST(a + b || '01' AS DATE), \
             TO_DATE(a || b, 'yyyymmdd'), CAST(x AS DATE), \
             (CAST(b AS DATE) - CAST('20000101' AS DATE)), \
             (TO_DATE('20000101', 'yyyymmdd') + 1) FROM t;"
        );
        assert_eq!(
            nz(
                "SELECT CONVERT(VARCHAR, d, 112), CONVERT(VARCHAR(8), d, 112), \
                CONVERT(DATE, x), DATEADD(hour, 1, d) FROM t;"
            ),
            "SELECT TO_CHAR(d, 'YYYYMMDD'), CONVERT(VARCHAR(8), d, 112), CONVERT(DATE, x), \
             DATEADD(hour, 1, d) FROM t;"
        );
    }
}
