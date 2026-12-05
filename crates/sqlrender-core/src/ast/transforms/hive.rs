//! Hive. SqlRender writes HiveQL by text replacement with its hive rows of
//! `replacementPatterns.csv` (there is no Java side for hive). The rules below are those rows,
//! applied to the parse tree.
//!
//! **Temp tables** are Hive's own (`TempStrategy::Native`, see `temp_tables`): `#name` →
//! `name`, with no session id and no temp emulation schema (SqlRender's `#` row writes nothing
//! for the `#`). A global temp name (`##g`) is `g` too: SqlRender makes `CREATE TABLE ##g` a
//! table `g` (its `CREATE TABLE #@table` row runs before its `##` rows) but keeps `##g` in
//! every other statement, which Hive cannot parse.
//!
//! **Functions and types** ([`rewrite`], source side), as SqlRender writes them:
//!
//! | T-SQL | Hive |
//! |---|---|
//! | `DATEADD(d\|dd\|day, n, CAST(x AS DATE))` / `DATEADD(…, n, x)` | `DATE_ADD(x, n)` / `DATE_ADD(CAST(x AS TIMESTAMP), n)` |
//! | `DATEADD(m\|mm\|month, n, …)` | `CAST(ADD_MONTHS(…, n) AS TIMESTAMP)`, the date as for `DATE_ADD` |
//! | `DATEADD(yy\|yyyy\|year, n, …)` | `CAST(ADD_MONTHS(…, 12 * n) AS TIMESTAMP)` |
//! | `DATEDIFF(d\|dd\|day, s, e)` | `day(CAST(e AS TIMESTAMP) - CAST(s AS TIMESTAMP))` |
//! | `DATEDIFF(yy\|yyyy\|year, s, e)` | `(YEAR(CAST(e AS TIMESTAMP)) - YEAR(CAST(s AS TIMESTAMP)))` |
//! | `DATEDIFF(m\|mm\|month, s, e)` | `CAST(MONTHS_BETWEEN(CAST(e AS TIMESTAMP), CAST(s AS TIMESTAMP)) AS INT)` |
//! | `DATEFROMPARTS(y, m, d)` | `CAST(CONCAT(CAST(y AS STRING),'-',CAST(m AS STRING),'-',CAST(d AS STRING)) AS TIMESTAMP)` |
//! | `EOMONTH(d)` | `CAST(last_day(d) AS TIMESTAMP)` |
//! | `GETDATE()` | `unix_timestamp()` |
//! | `YEAR(unix_timestamp())` (also from `YEAR(GETDATE())`) | `year(from_unixtime(unix_timestamp()))` |
//! | `IIF(c, a, b)` | `CASE WHEN c THEN a ELSE b END` |
//! | `ISNUMERIC(a)` | `case when cast(a as double) is not null then 1 else 0 end` ([`spelling`]) |
//! | `CHARINDEX(a, b)` | `INSTR(b, a)` |
//! | `LEFT(s, n)` / `RIGHT(s, n)` | `SUBSTR(s, 1, n)` / `SUBSTR(s, -n)` |
//! | `LEN` / `COUNT_BIG` / `STDEV` / `VAR` / `ISNULL` | `LENGTH` / `COUNT` / `STDDEV_POP` / `VARIANCE` / `COALESCE` |
//! | `LOG(a)` | `LN(a)` |
//! | `NEWID()` | `reflect('java.util.UUID','randomUUID')` |
//! | `ROUND(a, b)` | `ROUND(CAST(a AS DOUBLE), b)` |
//! | `SQUARE(a)` | `((a)*(a))` |
//! | `HASHBYTES('MD5', a)` / `CONVERT(VARBINARY, a, 1)` | `hash(a)` / `a` |
//! | `TRY_CAST(a AS t)` | `CAST(a AS t)` |
//! | `CAST(a AS VARCHAR)` | `CAST(a AS VARCHAR(1000))` |
//! | `DATE`, `DATETIME`, `DATETIME2` / `REAL` / `CHAR` | `TIMESTAMP` / `FLOAT` / `CHAR(1)` |
//! | a column's `NOT NULL` or `NULL` after `BIGINT`, `BOOLEAN`, `CHAR`, `DECIMAL`, `DOUBLE`, `FLOAT`, `INT`, `REAL`, `SMALLINT`, `TIMESTAMP`, `TINYINT` (no length or precision), `VARCHAR(n)` or a type that becomes `TIMESTAMP` | nothing |
//! | a column's `DEFAULT GETDATE()` | nothing |
//! | `SELECT DISTINCT a FROM x INTERSECT SELECT DISTINCT a FROM y` | `SELECT t1.a FROM (SELECT DISTINCT a FROM x UNION ALL SELECT DISTINCT a FROM y) AS t1 GROUP BY a HAVING COUNT(*) >= 2` |
//! | `a.dbo.t`, `TOP n` | `a.t`, `LIMIT n` |
//!
//! Where SqlRender's text replacement writes something other than it means, the rule is
//! applied to the tree instead: `RIGHT(s, a + 1)` is `SUBSTR(s, -(a + 1))` (SqlRender:
//! `-a + 1`), `DATEADD(year, a + 1, d)` is `ADD_MONTHS(…, 12 * (a + 1))` (SqlRender:
//! `12 * a + 1`).
//!
//! Beyond SqlRender, each because its output would fail on Hive or give a wrong result:
//! - `LOG(a, b)` is `LOG(b, a)` (SqlRender: `LN(a, b)`, which Hive rejects).
//! - `NVARCHAR(n)` / `NCHAR(n)` are `VARCHAR(n)` / `CHAR(n)`, and `TEXT`, `NTEXT`,
//!   `[N]VARCHAR(MAX)` are `STRING` (SqlRender keeps them; Hive has none of them).
//! - `DATEPART(year | month | day, d)` is `year(d)` / `month(d)` / `day(d)`. SqlRender writes
//!   `year(from_unixtime(unix_timestamp()))`, the current year whatever `d` is.
//! - A string concatenation with `+` is `||` (`concat`); SqlRender keeps `+`, with which Hive
//!   adds the strings as numbers (`'a' + 'b'` is `NULL`).
//! - `--HINT PARTITION(p)` before a `CREATE TABLE` takes the column named `p` (SqlRender: the
//!   first column, whatever its name) and its type into `PARTITIONED BY` (SqlRender: the hint
//!   text, without a type unless the hint has one).
//!
//! Other date parts, `DATEDIFF_BIG`, other `DATEPART`s and every date `CONVERT` stay as written
//! (`date_guard`), so they fail on Hive, as SqlRender's output does.
//!
//! **Statements** ([`statements`], target side, last), each in SqlRender's layout:
//! - `SELECT … INTO t FROM …` → `CREATE [TEMPORARY ]TABLE IF NOT EXISTS t AS\nSELECT\n…\nFROM\n…`.
//! - `WITH a AS (…), … SELECT … INTO t FROM …` → each CTE first becomes a temp table (`DROP
//!   TABLE IF EXISTS a; …` for every CTE on one line, then `CREATE TEMPORARY TABLE a AS …;` for
//!   each; SqlRender's rows keep a CTE's parentheses unless there are three to five CTEs), then
//!   `CREATE TEMPORARY TABLE t AS SELECT … FROM …` for a temp `t` and `CREATE TABLE IF NOT
//!   EXISTS t AS\nSELECT\n…` otherwise. A CTE's column list names the columns of its first
//!   `SELECT` (SqlRender drops it, so the columns keep their own names).
//! - `CREATE TABLE #t (…)` → `CREATE TEMPORARY TABLE IF NOT EXISTS t (…)`.
//! - `--HINT PARTITION(p)` / `--HINT BUCKET(b, n)` before a `CREATE TABLE t (…)` → `…
//!   PARTITIONED BY (p <type>)` (the column `p` taken out of the list) / `… CLUSTERED BY (b)
//!   INTO n BUCKETS`; the hint line stays.
//! - `CREATE INDEX …`, `DROP INDEX …` → `-- hive does not support indexes`.
//! - `UPDATE STATISTICS t` → `-- hive does not support COMPUTE STATS`.
//! - `ALTER TABLE t ADD a <type>[, …]` → `ALTER TABLE t ADD COLUMNS (a <type>[, …])`, beyond
//!   SqlRender, which keeps `ADD a <type>`: Hive adds columns only with `ADD COLUMNS (…)`. Every
//!   added column loses its `NOT NULL` / `NULL`, which Hive rejects there.
//!
//! SqlRender's statement patterns end in `;`, so it leaves an unterminated `SELECT … INTO` as
//! written, which Hive rejects; here it gets the same translation as a terminated one.

use super::build::{
    cast, mul, named_type, number, paren, pin_to_target, string, string_value, sub, target_func,
};
use super::functions::case;
use super::shared::{command, table_name, writer};
use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use polyglot_sql::expressions::{
    Alias, AlterTableAction, Cast, ColumnConstraint, ColumnDef, ConstraintType, CreateTable, Cte,
    DataType, Function, Intersect, Literal, Null, Raw, UnaryOp, With,
};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{Dialect, DialectType, Expression};

const HIVE: TargetDialect = TargetDialect::Hive;

/// What SqlRender writes for `CREATE INDEX` and `DROP INDEX`.
const NO_INDEXES: &str = "-- hive does not support indexes";

/// What SqlRender writes for `UPDATE STATISTICS`.
const NO_STATISTICS: &str = "-- hive does not support COMPUTE STATS";

/// The pinned call [`spelling`] writes as SqlRender's `ISNUMERIC` text.
const ISNUMERIC: &str = "ISNUMERIC";

// ---------------------------------------------------------------------------------------------
// Source side

/// The Hive function, type and query rules (see the module docs).
pub(crate) fn rewrite(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    // Functions first, while the casts still have their written type: the `DATEADD` rows
    // read a `CAST(x AS DATE)` argument.
    let e = transform_all(e, &|n| {
        Ok(match n {
            Expression::IfFunc(f) => case(f.condition, f.true_value, f.false_value),
            Expression::Function(f) => function(*f),
            // T-SQL `LOG(n)` is the natural log; polyglot parses it as `Ln`.
            Expression::Ln(l) => call("LN", vec![l.this]),
            Expression::Log(l) => match l.base {
                Some(base) => call("LOG", vec![base, l.this]),
                None => call("LN", vec![l.this]),
            },
            Expression::Length(u) => call("LENGTH", vec![u.this]),
            Expression::Year(u) if is_call(&u.this, "unix_timestamp", 0) => {
                call("year", vec![call("from_unixtime", vec![u.this])])
            }
            Expression::TryCast(c) => Expression::Cast(c),
            Expression::Intersect(i) => intersect(*i)?,
            other => other,
        })
    })?;
    transform_all(e, &|n| {
        Ok(match n {
            Expression::Cast(mut c) if !is_pinned(&c) => {
                if matches!(c.to, DataType::VarChar { length: None, .. }) {
                    c.to = named_type("VARCHAR(1000)");
                } else {
                    hive_type(&mut c.to);
                }
                pin(&mut c);
                Expression::Cast(c)
            }
            Expression::DataType(mut t) => {
                hive_type(&mut t);
                Expression::DataType(t)
            }
            Expression::CreateTable(mut c) => {
                c.columns.iter_mut().for_each(column);
                Expression::CreateTable(c)
            }
            Expression::AlterTable(mut a) => {
                for action in &mut a.actions {
                    if let AlterTableAction::AddColumn { column: col, .. } = action {
                        column(col);
                    }
                }
                Expression::AlterTable(a)
            }
            other => other,
        })
    })
}

fn call(name: &str, args: Vec<Expression>) -> Expression {
    target_func(HIVE, name, args)
}

/// `f` renamed to `name` and written as is for Hive, keeping its other fields (`DISTINCT`).
fn renamed(mut f: Function, name: &str) -> Expression {
    f.name = name.to_string();
    pin_to_target(&mut f, HIVE);
    Expression::Function(Box::new(f))
}

fn is_call(e: &Expression, name: &str, n: usize) -> bool {
    matches!(e, Expression::Function(f) if f.name.eq_ignore_ascii_case(name) && f.args.len() == n)
}

fn function(f: Function) -> Expression {
    let name = f.name.to_ascii_uppercase();
    let a = &f.args;
    match (name.as_str(), a.len()) {
        ("ROUND", 2) => call(
            "ROUND",
            vec![cast(a[0].clone(), named_type("DOUBLE")), a[1].clone()],
        ),
        ("HASHBYTES", 2) if string_value(&a[0]).is_some_and(|s| s.eq_ignore_ascii_case("MD5")) => {
            call("hash", vec![a[1].clone()])
        }
        ("CONVERT", 3)
            if matches!(&a[0], Expression::DataType(DataType::VarBinary { .. }))
                && is_number(&a[2], "1") =>
        {
            a[1].clone()
        }
        ("GETDATE", 0) => call("unix_timestamp", vec![]),
        ("NEWID", 0) => call(
            "reflect",
            vec![string("java.util.UUID"), string("randomUUID")],
        ),
        ("COUNT_BIG", 1) => renamed(f, "COUNT"),
        ("STDEV", 1) => renamed(f, "STDDEV_POP"),
        ("VAR", 1) => renamed(f, "VARIANCE"),
        ("CHARINDEX", 2) => call("INSTR", vec![a[1].clone(), a[0].clone()]),
        ("LEFT", 2) => call("SUBSTR", vec![a[0].clone(), number(1), a[1].clone()]),
        ("RIGHT", 2) => call("SUBSTR", vec![a[0].clone(), negated(a[1].clone())]),
        ("SQUARE", 1) => {
            let x = || paren(a[0].clone());
            paren(mul(x(), x()))
        }
        ("ISNUMERIC", 1) => call(ISNUMERIC, f.args),
        ("DATEFROMPARTS", 3) => {
            let text = |e: &Expression| cast(e.clone(), named_type("STRING"));
            let parts = vec![
                text(&a[0]),
                string("-"),
                text(&a[1]),
                string("-"),
                text(&a[2]),
            ];
            cast(call("CONCAT", parts), named_type("TIMESTAMP"))
        }
        ("EOMONTH", 1) => cast(call("last_day", f.args), named_type("TIMESTAMP")),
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
            Some(p) => call(p.name(), vec![a[1].clone()]),
            None => Expression::Function(Box::new(f)),
        },
        _ => Expression::Function(Box::new(f)),
    }
}

/// The date parts SqlRender's hive rules translate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Year,
    Month,
    Day,
}

impl Part {
    fn name(self) -> &'static str {
        match self {
            Part::Year => "year",
            Part::Month => "month",
            Part::Day => "day",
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

fn timestamp(e: Expression) -> Expression {
    cast(e, named_type("TIMESTAMP"))
}

/// SqlRender's `DATEADD` rows: the date of `CAST(x AS DATE)` is `x`, any other date is cast to
/// `TIMESTAMP`.
fn date_add(part: Part, n: Expression, d: Expression) -> Expression {
    let d = match d {
        Expression::Cast(c) if c.to == DataType::Date => c.this,
        other => timestamp(other),
    };
    match part {
        Part::Day => call("DATE_ADD", vec![d, n]),
        Part::Month => timestamp(call("ADD_MONTHS", vec![d, n])),
        Part::Year => timestamp(call("ADD_MONTHS", vec![d, mul(number(12), operand(n))])),
    }
}

/// SqlRender's `DATEDIFF` rows.
fn date_diff(part: Part, start: Expression, end: Expression) -> Expression {
    match part {
        Part::Day => call("day", vec![sub(timestamp(end), timestamp(start))]),
        Part::Year => paren(sub(
            call("YEAR", vec![timestamp(end)]),
            call("YEAR", vec![timestamp(start)]),
        )),
        Part::Month => cast(
            call("MONTHS_BETWEEN", vec![timestamp(end), timestamp(start)]),
            named_type("INT"),
        ),
    }
}

/// `n` as an operand of `*` or unary `-`: parenthesised unless it is a single term.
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

/// `-n`.
fn negated(n: Expression) -> Expression {
    Expression::Neg(Box::new(UnaryOp {
        this: operand(n),
        inferred_type: None,
    }))
}

fn is_number(e: &Expression, n: &str) -> bool {
    matches!(e, Expression::Literal(l) if matches!(l.as_ref(), Literal::Number(v) if v == n))
}

/// A cast to a type the Hive rules named is pinned until `spelling::rewrite`, so polyglot's
/// Hive pass cannot respell it.
fn pin(c: &mut Cast) {
    if matches!(c.to, DataType::Custom { .. }) {
        c.inferred_type = Some(c.to.clone());
    }
}

fn is_pinned(c: &Cast) -> bool {
    matches!((&c.to, &c.inferred_type), (DataType::Custom { name }, Some(DataType::Custom { name: pinned })) if name == pinned)
}

/// The type's T-SQL spelling, upper case (`NVARCHAR(10)`).
fn tsql_text(t: &DataType) -> Option<String> {
    polyglot_sql::generate_data_type(t, DialectType::TSQL)
        .ok()
        .map(|s| s.to_ascii_uppercase())
}

/// The first word and the parenthesised length of a type's T-SQL spelling.
fn word_and_length(t: &DataType) -> Option<(String, Option<String>)> {
    let text = tsql_text(t)?;
    let word: String = text
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect();
    let length = text
        .split_once('(')
        .and_then(|(_, rest)| rest.strip_suffix(')'))
        .map(|s| s.trim().to_string());
    Some((word, length))
}

/// A type by SqlRender's hive rules, and the types Hive lacks (see the module docs); other
/// types are left to polyglot's Hive pass.
fn hive_type(t: &mut DataType) {
    let name = match &*t {
        DataType::Date => "TIMESTAMP".to_string(),
        DataType::Timestamp {
            timezone: false, ..
        } => "TIMESTAMP".to_string(),
        DataType::Float {
            real_spelling: true,
            ..
        } => "FLOAT".to_string(),
        ty if super::types::is_varchar_max(ty) => "STRING".to_string(),
        // As written, as SqlRender keeps them; polyglot's Hive pass would respell them
        // (`TINYINT` → `SMALLINT`, `FLOAT` → `DOUBLE`, `CHAR(n)` → `STRING`, `DECIMAL` →
        // `NUMERIC`).
        DataType::TinyInt { length: None } => "TINYINT".to_string(),
        DataType::Float {
            precision: None,
            scale: None,
            real_spelling: false,
        } => "FLOAT".to_string(),
        DataType::Char { length: Some(n) } => format!("CHAR({n})"),
        DataType::Decimal { precision, scale } => match (precision, scale) {
            (Some(p), Some(s)) => format!("DECIMAL({p}, {s})"),
            (Some(p), None) => format!("DECIMAL({p})"),
            _ => "DECIMAL".to_string(),
        },
        ty => match word_and_length(ty) {
            Some((word, length)) => match (word.as_str(), length) {
                ("DATETIME" | "DATETIME2", _) => "TIMESTAMP".to_string(),
                ("TEXT" | "NTEXT", _) => "STRING".to_string(),
                ("NVARCHAR", Some(n)) if n.chars().all(|c| c.is_ascii_digit()) => {
                    format!("VARCHAR({n})")
                }
                ("NVARCHAR", Some(_)) => "STRING".to_string(),
                ("NCHAR", Some(n)) => format!("CHAR({n})"),
                ("CHAR" | "NCHAR", None) => "CHAR(1)".to_string(),
                _ => return,
            },
            None => return,
        },
    };
    *t = named_type(&name);
}

/// SqlRender's column rules: its types, the `<type> NOT NULL` / `<type> NULL` rows (see
/// [`drops_nullability`]) and the `DEFAULT unix_timestamp()` rows.
fn column(col: &mut ColumnDef) {
    if drops_nullability(&col.data_type) {
        drop_nullability(col);
    }
    hive_type(&mut col.data_type);
    let is_now = |e: &Expression| is_call(e, "unix_timestamp", 0);
    if col.default.as_ref().is_some_and(is_now) {
        col.default = None;
    }
    col.constraints
        .retain(|c| !matches!(c, ColumnConstraint::Default(e) if is_now(e)));
    let has_default = col.default.is_some()
        || col
            .constraints
            .iter()
            .any(|c| matches!(c, ColumnConstraint::Default(_)));
    if !has_default {
        col.constraint_order
            .retain(|c| !matches!(c, ConstraintType::Default));
    }
}

/// Removes a column's `NOT NULL` / `NULL`.
fn drop_nullability(col: &mut ColumnDef) {
    col.nullable = None;
    col.constraints
        .retain(|k| !matches!(k, ColumnConstraint::NotNull | ColumnConstraint::Null));
    col.constraint_order
        .retain(|k| !matches!(k, ConstraintType::NotNull | ConstraintType::Null));
}

/// Whether SqlRender's `<type> NOT NULL` / `<type> NULL` rows drop a column's nullability:
/// `BIGINT`, `BOOLEAN`, `CHAR`, `DECIMAL`, `DOUBLE`, `FLOAT`, `INT` (which polyglot's T-SQL
/// spelling writes `INTEGER`), `REAL`, `SMALLINT`, `TIMESTAMP` and `TINYINT` without a length
/// or precision, `VARCHAR(n)`, and `DATE`, `DATETIME` and `DATETIME2`, which its rows make
/// `TIMESTAMP` first.
fn drops_nullability(t: &DataType) -> bool {
    let Some((word, length)) = word_and_length(t) else {
        return false;
    };
    match length {
        Some(_) => word == "VARCHAR",
        None => matches!(
            word.as_str(),
            "BIGINT"
                | "BOOLEAN"
                | "CHAR"
                | "DECIMAL"
                | "DOUBLE"
                | "FLOAT"
                | "INT"
                | "INTEGER"
                | "REAL"
                | "SMALLINT"
                | "TIMESTAMP"
                | "TINYINT"
                | "DATE"
                | "DATETIME"
                | "DATETIME2"
        ),
    }
}

/// SqlRender's `SELECT DISTINCT @a FROM @b INTERSECT SELECT DISTINCT @a FROM @c` row: the same
/// plain columns selected `DISTINCT` on both sides. Any other `INTERSECT` stays one. Used by hive
/// and impala.
pub(super) fn intersect(mut i: Intersect) -> polyglot_sql::Result<Expression> {
    let columns = |e: &Expression| -> Option<Vec<String>> {
        let Expression::Select(s) = e else {
            return None;
        };
        if !s.distinct || s.distinct_on.is_some() || s.into.is_some() || s.top.is_some() {
            return None;
        }
        s.expressions
            .iter()
            .map(|x| match x {
                Expression::Column(c) if c.table.is_none() && !c.name.quoted => {
                    Some(c.name.name.clone())
                }
                _ => None,
            })
            .collect()
    };
    let plain = !i.all
        && i.with.is_none()
        && i.order_by.is_none()
        && i.limit.is_none()
        && i.offset.is_none();
    let same = match (columns(&i.left), columns(&i.right)) {
        (Some(l), Some(r)) if !l.is_empty() && l == r => Some(l),
        _ => None,
    };
    let (true, Some(list)) = (plain, same) else {
        return Ok(Expression::Intersect(Box::new(i)));
    };
    let list = list.join(", ");
    let template = format!(
        "SELECT t1.{list} FROM (SELECT 1 UNION ALL SELECT 2) AS t1 GROUP BY {list} \
         HAVING COUNT(*) >= 2"
    );
    let unexpected = || polyglot_sql::Error::Internal(format!("unexpected parse of {template}"));
    let mut parsed = polyglot_sql::parse_by_name(&template, "tsql")?;
    let Some(Expression::Select(mut s)) = parsed.pop() else {
        return Err(unexpected());
    };
    let Some(Expression::Subquery(q)) = s.from.as_mut().and_then(|f| f.expressions.first_mut())
    else {
        return Err(unexpected());
    };
    let Expression::Union(u) = &mut q.this else {
        return Err(unexpected());
    };
    u.left = std::mem::replace(&mut i.left, Expression::Null(Null));
    u.right = std::mem::replace(&mut i.right, Expression::Null(Null));
    Ok(Expression::Select(s))
}

// ---------------------------------------------------------------------------------------------
// Target side

/// SqlRender's lower-case `ISNUMERIC` text: `case when cast(a as double) is not null then 1
/// else 0 end`.
pub(crate) fn spelling(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let d = writer(ctx)?;
    transform_all(e, &|n| match n {
        // An unrendered SqlRender parameter (the only named parameter in the T-SQL input,
        // `ohdsi_dialect::protect_params`) stays `@name`; polyglot's Hive pass makes it
        // `${name}`, a Hive variable.
        Expression::Parameter(p) if p.name.is_some() => Ok(Expression::Raw(Raw {
            sql: format!("@{}", p.name.unwrap_or_default()),
        })),
        Expression::Function(f) if f.name == ISNUMERIC && f.args.len() == 1 => {
            let x = d.generate(&f.args[0])?;
            Ok(Expression::Raw(Raw {
                sql: format!("case when cast({x} as double) is not null then 1 else 0 end"),
            }))
        }
        other => Ok(other),
    })
}

/// Last target pass: the statement-level rules (see the module docs). A statement SqlRender
/// writes in a shape polyglot has no node for becomes a `Command` printed from the translated
/// nodes by the write dialect's generator.
pub(crate) fn statements(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let d = writer(ctx)?;
    match e {
        // A column list with a query is not T-SQL; it stays as written.
        Expression::CreateTable(ct) if ct.as_select.is_some() && ct.columns.is_empty() => {
            command(create_table_as(*ct, &d)?)
        }
        Expression::CreateTable(ct) if !ct.columns.is_empty() && ct.as_select.is_none() => {
            create_table(*ct, ctx, &d)
        }
        Expression::CreateIndex(_) | Expression::DropIndex(_) => command(NO_INDEXES.to_string()),
        // `UPDATE STATISTICS`, which `statements::rewrite` makes an `ANALYZE`.
        Expression::Analyze(_) => command(NO_STATISTICS.to_string()),
        Expression::AlterTable(mut a)
            if !a.actions.is_empty()
                && a.actions.iter().all(|x| {
                    matches!(
                        x,
                        AlterTableAction::AddColumn {
                            if_not_exists: false,
                            position: None,
                            ..
                        }
                    )
                }) =>
        {
            let columns = std::mem::take(&mut a.actions)
                .into_iter()
                .filter_map(|x| match x {
                    // Hive rejects `NOT NULL` and `NULL` on every column of `ADD COLUMNS (…)`.
                    AlterTableAction::AddColumn { mut column, .. } => {
                        drop_nullability(&mut column);
                        Some(column)
                    }
                    _ => None,
                })
                .collect();
            a.actions = vec![AlterTableAction::AddColumns {
                columns,
                cascade: false,
            }];
            Ok(Expression::AlterTable(a))
        }
        other => Ok(other),
    }
}

/// A `CREATE TABLE … AS`, made from `SELECT … INTO` (see the module docs).
fn create_table_as(mut ct: CreateTable, d: &Dialect) -> polyglot_sql::Result<String> {
    let name = table_name(&ct.name, d)?;
    let Some(mut query) = ct.as_select.take() else {
        return Err(polyglot_sql::Error::Internal(
            "CREATE TABLE without AS".into(),
        ));
    };
    let temporary = if ct.temporary { "TEMPORARY " } else { "" };
    let Some(with) = take_with(&mut query) else {
        let body = layout(&query, d)?;
        return Ok(format!(
            "CREATE {temporary}TABLE IF NOT EXISTS {name} AS\n{body}"
        ));
    };
    // SqlRender's rows for three to five CTEs take each CTE's query out of its parentheses.
    let bare = (3..=5).contains(&with.ctes.len());
    let mut drops = Vec::new();
    let mut creates = Vec::new();
    for mut cte in with.ctes {
        alias_columns(&mut cte);
        let cte_name = d.generate(&Expression::Identifier(cte.alias.clone()))?;
        let body = d.generate(&cte.this)?;
        let body = if bare { body } else { format!("({body})") };
        drops.push(format!("DROP TABLE IF EXISTS {cte_name};"));
        creates.push(format!("CREATE TEMPORARY TABLE {cte_name} AS {body};"));
    }
    let last = if ct.temporary {
        format!("CREATE TEMPORARY TABLE {name} AS {}", d.generate(&query)?)
    } else {
        format!(
            "CREATE TABLE IF NOT EXISTS {name} AS\n{}",
            layout(&query, d)?
        )
    };
    Ok(format!(
        "{}\n{}\n{last}",
        drops.join(" "),
        creates.join("\n")
    ))
}

/// `query` as `SELECT\n<list>\nFROM\n<rest>` (SqlRender's `SELECT … INTO` rows). Used by hive,
/// impala and netezza.
pub(super) fn layout(query: &Expression, d: &Dialect) -> polyglot_sql::Result<String> {
    let body = super::tsql::select_layout(query, d)?;
    // Without a `FROM`, SqlRender's `SELECT @a INTO @b;` row still breaks the line after
    // `SELECT`.
    if !body.contains('\n') {
        if let Some(rest) = body.strip_prefix("SELECT ") {
            return Ok(format!("SELECT\n{rest}"));
        }
    }
    Ok(body)
}

/// The `WITH` of a query, taken off it.
fn take_with(q: &mut Expression) -> Option<With> {
    match q {
        Expression::Select(s) => s.with.take(),
        Expression::Union(u) => u.with.take(),
        Expression::Intersect(i) => i.with.take(),
        Expression::Except(x) => x.with.take(),
        _ => None,
    }
}

/// A CTE's column list as aliases of its first `SELECT`'s columns: the temp table it becomes
/// has no column list. An alias on `*` makes the statement fail, as it must.
fn alias_columns(cte: &mut Cte) {
    if cte.columns.is_empty() {
        return;
    }
    let Some(select) = super::statements::leftmost_select(&mut cte.this) else {
        return;
    };
    let columns = std::mem::take(&mut cte.columns);
    for (x, name) in select.expressions.iter_mut().zip(columns) {
        let this = match std::mem::replace(x, Expression::Null(Null)) {
            Expression::Alias(a) => a.this,
            other => other,
        };
        *x = Expression::Alias(Box::new(Alias {
            this,
            alias: name,
            column_aliases: Vec::new(),
            alias_explicit_as: true,
            alias_keyword: None,
            pre_alias_comments: Vec::new(),
            trailing_comments: Vec::new(),
            inferred_type: None,
        }));
    }
}

/// A `CREATE TABLE` with a column list: a temp table is `CREATE TEMPORARY TABLE IF NOT
/// EXISTS`; the `PARTITION` and `BUCKET` hints add their clauses (see the module docs).
fn create_table(
    mut ct: CreateTable,
    ctx: &TransformCtx,
    d: &Dialect,
) -> polyglot_sql::Result<Expression> {
    if ct.temporary {
        ct.if_not_exists = true;
        return Ok(Expression::CreateTable(Box::new(ct)));
    }
    let mut tail = String::new();
    if let Some(p) = hint_args(ctx, "PARTITION") {
        let wanted = p.split_whitespace().next().unwrap_or_default();
        if let Some(at) = ct
            .columns
            .iter()
            .position(|c| c.name.name.eq_ignore_ascii_case(wanted))
        {
            let col = ct.columns.remove(at);
            let ty = d.generate(&Expression::DataType(col.data_type.clone()))?;
            let name = d.generate(&Expression::Identifier(col.name.clone()))?;
            tail.push_str(&format!("\nPARTITIONED BY ({name} {ty})"));
        }
    }
    if let Some(b) = hint_args(ctx, "BUCKET") {
        if let Some((column, size)) = b.split_once(',') {
            tail.push_str(&format!(
                "\nCLUSTERED BY ({}) INTO {} BUCKETS",
                column.trim(),
                size.trim()
            ));
        }
    }
    if tail.is_empty() {
        return Ok(Expression::CreateTable(Box::new(ct)));
    }
    let head = d.generate(&Expression::CreateTable(Box::new(ct)))?;
    command(format!("{head}{tail}"))
}

/// The text inside `--HINT <name>(…)`, if the statement has that hint.
fn hint_args(ctx: &TransformCtx, name: &str) -> Option<String> {
    ctx.hints.iter().find_map(|h| {
        let rest = h.get(6..)?.trim_start();
        let head = rest.get(..name.len())?;
        if !head.eq_ignore_ascii_case(name) {
            return None;
        }
        let inner = rest[name.len()..].trim_start().strip_prefix('(')?;
        let end = inner.rfind(')')?;
        Some(inner[..end].trim().to_string())
    })
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::tr;
    use crate::dialect::TargetDialect;

    fn hive(sql: &str) -> String {
        tr(sql, TargetDialect::Hive)
    }

    /// Types and nullability, as SqlRender writes them (its spacing aside), and beyond it
    /// `NVARCHAR(n)`, `NCHAR(n)`, `TEXT` and `VARCHAR(MAX)`, which Hive does not have.
    #[test]
    fn column_types() {
        assert_eq!(
            hive(
                "CREATE TABLE t (a INT NOT NULL, b BIGINT NULL, d TINYINT, \
                 f DECIMAL(10,2) NOT NULL, i FLOAT, j REAL, k CHAR(5), kk CHAR, \
                 m NVARCHAR(10), n VARCHAR(MAX), o DATE NOT NULL, p DATETIME, q DATETIME2, \
                 r TEXT, l VARCHAR(10) NOT NULL, s VARCHAR NOT NULL, z NCHAR(3));"
            ),
            "CREATE TABLE t (a INT, b BIGINT, d TINYINT, f DECIMAL(10, 2) NOT NULL, i FLOAT, \
             j FLOAT, k CHAR(5), kk CHAR(1), m VARCHAR(10), n STRING, o TIMESTAMP, \
             p TIMESTAMP, q TIMESTAMP, r STRING, l VARCHAR(10), s STRING NOT NULL, z CHAR(3));"
        );
        assert_eq!(
            hive("CREATE TABLE t (a INT, d DATETIME DEFAULT GETDATE());"),
            "CREATE TABLE t (a INT, d TIMESTAMP);"
        );
        assert_eq!(
            hive(
                "SELECT CAST(a AS VARCHAR), CAST(i AS FLOAT), CAST(d AS TINYINT), \
                 CAST(g AS DECIMAL(10,2)), CAST(k AS CHAR(5)), CAST(o AS DATE), \
                 TRY_CAST(a AS INT) FROM t;"
            ),
            "SELECT CAST(a AS VARCHAR(1000)), CAST(i AS FLOAT), CAST(d AS TINYINT), \
             CAST(g AS DECIMAL(10, 2)), CAST(k AS CHAR(5)), CAST(o AS TIMESTAMP), \
             CAST(a AS INT) FROM t;"
        );
    }

    /// `ADD COLUMNS (…)`, Hive's only way to add columns (SqlRender keeps `ADD c TIMESTAMP`).
    #[test]
    fn alter_table_add_columns() {
        assert_eq!(
            hive("ALTER TABLE t ADD c DATETIME;"),
            "ALTER TABLE t ADD COLUMNS (c TIMESTAMP);"
        );
        assert_eq!(
            hive("ALTER TABLE t ADD a INT, b VARCHAR(10);"),
            "ALTER TABLE t ADD COLUMNS (a INT, b VARCHAR(10));"
        );
        // SqlRender 1.20.0 drops the nullability and the `GETDATE()` default here, as in
        // `CREATE TABLE` (Hive rejects `NOT NULL` in `ADD COLUMNS`).
        assert_eq!(
            hive("ALTER TABLE t ADD c INT NOT NULL;"),
            "ALTER TABLE t ADD COLUMNS (c INT);"
        );
        assert_eq!(
            hive("ALTER TABLE t ADD a VARCHAR(10) NOT NULL, b DATE NULL;"),
            "ALTER TABLE t ADD COLUMNS (a VARCHAR(10), b TIMESTAMP);"
        );
        // Beyond SqlRender, which keeps `NOT NULL` for types outside its rows, Hive rejects any
        // nullability in `ADD COLUMNS (…)`, so it is dropped on every added column.
        assert_eq!(
            hive(
                "ALTER TABLE t ADD c DECIMAL(10,2) NOT NULL, d NVARCHAR(10) NOT NULL, \
                 e VARCHAR NOT NULL, f TEXT NULL, g VARCHAR(MAX) NOT NULL;"
            ),
            "ALTER TABLE t ADD COLUMNS (c DECIMAL(10, 2), d VARCHAR(10), e STRING, f STRING, \
             g STRING);"
        );
        assert_eq!(
            hive("ALTER TABLE t ADD c DATETIME NOT NULL DEFAULT GETDATE();"),
            "ALTER TABLE t ADD COLUMNS (c TIMESTAMP);"
        );
    }

    /// `CREATE TABLE #t LIKE s` stays temporary (SqlRender: a permanent `CREATE TABLE t LIKE s`).
    #[test]
    fn create_table_like() {
        assert_eq!(
            hive("CREATE TABLE #t LIKE s;"),
            "CREATE TEMPORARY TABLE t LIKE s;"
        );
    }

    /// The function rows, with `DISTINCT` kept on renamed aggregates.
    #[test]
    fn functions() {
        assert_eq!(
            hive("SELECT COUNT_BIG(DISTINCT a), STDEV(DISTINCT b), VAR(c) FROM t;"),
            "SELECT COUNT(DISTINCT a), STDDEV_POP(DISTINCT b), VARIANCE(c) FROM t;"
        );
        assert_eq!(
            hive(
                "SELECT ISNUMERIC(a), IIF(a > 1, 'x', 'y'), CHARINDEX('a', b), LEFT(b, 2), \
                 RIGHT(b, 2), SQUARE(a), ROUND(a, 2), LOG(a), LOG(a, 2), LEN(b), NEWID(), \
                 GETDATE() FROM t;"
            ),
            "SELECT case when cast(a as double) is not null then 1 else 0 end, \
             CASE WHEN a > 1 THEN 'x' ELSE 'y' END, INSTR(b, 'a'), SUBSTR(b, 1, 2), \
             SUBSTR(b, -2), ((a) * (a)), ROUND(CAST(a AS DOUBLE), 2), LN(a), LOG(2, a), \
             LENGTH(b), reflect('java.util.UUID', 'randomUUID'), unix_timestamp() FROM t;"
        );
        assert_eq!(
            hive(
                "SELECT DATEFROMPARTS(y, m, d), EOMONTH(d), HASHBYTES('MD5', a), \
                 CONVERT(VARBINARY, a, 1) FROM t;"
            ),
            "SELECT CAST(CONCAT(CAST(y AS STRING), '-', CAST(m AS STRING), '-', \
             CAST(d AS STRING)) AS TIMESTAMP), CAST(last_day(d) AS TIMESTAMP), hash(a), a \
             FROM t;"
        );
    }

    /// `+` on strings is `||`; parameters stay `@p` (polyglot's Hive writes `${p}`). `+` between
    /// two columns stays `+`, as in SqlRender: without column types it cannot be told from
    /// addition (a known limitation; two string columns give `NULL` on Hive).
    #[test]
    fn concat_and_parameters() {
        assert_eq!(
            hive("SELECT 'a' + b, @p, a FROM t WHERE x = @y;"),
            "SELECT 'a' || b, @p, a FROM t WHERE x = @y;"
        );
        assert_eq!(hive("SELECT a + b FROM t;"), "SELECT a + b FROM t;");
    }

    #[test]
    fn intersect() {
        assert_eq!(
            hive("SELECT DISTINCT a FROM t INTERSECT SELECT DISTINCT a FROM s;"),
            "SELECT t1.a FROM (SELECT DISTINCT a FROM t UNION ALL SELECT DISTINCT a FROM s) \
             AS t1 GROUP BY a HAVING COUNT(*) >= 2;"
        );
    }

    /// Each CTE becomes a temp table; a CTE column list names the columns.
    #[test]
    fn select_into_with_ctes() {
        assert_eq!(
            hive(
                "WITH c1 AS (SELECT 1 AS a), c2 (b) AS (SELECT 2) \
                 SELECT a, b INTO #t FROM c1, c2;"
            ),
            "DROP TABLE IF EXISTS c1; DROP TABLE IF EXISTS c2;\n\
             CREATE TEMPORARY TABLE c1 AS (SELECT 1 AS a);\n\
             CREATE TEMPORARY TABLE c2 AS (SELECT 2 AS b);\n\
             CREATE TEMPORARY TABLE t AS SELECT a, b FROM c1 CROSS JOIN c2;"
        );
    }

    #[test]
    fn indexes_and_statistics() {
        assert_eq!(
            hive("CREATE INDEX idx ON t (a); UPDATE STATISTICS t; DROP INDEX idx ON t;"),
            "-- hive does not support indexes;\n-- hive does not support COMPUTE STATS;\n\
             -- hive does not support indexes;"
        );
    }

    #[test]
    fn partition_and_bucket_hints() {
        assert_eq!(
            hive("--HINT PARTITION(b int)\nCREATE TABLE t (a INT, b INT);"),
            "--HINT PARTITION(b int)\nCREATE TABLE t (a INT)\nPARTITIONED BY (b INT);"
        );
        assert_eq!(
            hive("--HINT BUCKET(a, 8)\nCREATE TABLE t (a INT, b INT);"),
            "--HINT BUCKET(a, 8)\nCREATE TABLE t (a INT, b INT)\nCLUSTERED BY (a) INTO 8 BUCKETS;"
        );
    }
}
