//! Impala. SqlRender writes Impala SQL by text replacement with its impala rows of
//! `replacementPatterns.csv`, then `StringUtils.replaceWithConcat` (a literal holding a quote
//! as a `CONCAT`, see `concat::replace_with_concat`). The rules below are those, applied to the
//! parse tree. The write dialect is polyglot's Hive (`ohdsi-impala`, with the Hive writer's
//! settings); every rule SqlRender writes differently for Impala is here, not shared with
//! `hive`.
//!
//! **Temp tables** are emulated (`TempStrategy::Emulated`, see `temp_tables`): `#name` →
//! `<schema>.<session id>name` (SqlRender's `#` → `%temp_prefix%%session_id%` row), a column
//! qualifier `#t.a` → `<session id>t.a`, and nothing is dropped before a `CREATE TABLE #t`
//! (SqlRender has no such row for impala). A global temp name (`##t`) stays as written, as
//! SqlRender's `##` rows protect it; Impala rejects it, as it rejects SqlRender's output.
//!
//! **Functions and types** ([`rewrite`], source side), as SqlRender writes them, in the order
//! of its rows:
//!
//! | T-SQL | Impala |
//! |---|---|
//! | `TRY_CAST(a AS t)` | `CAST(a AS t)` |
//! | `IIF(c, a, b)` | `CASE WHEN c THEN a ELSE b END` |
//! | `CHARINDEX(a, b)` | `INSTR(b, a)` |
//! | `COUNT_BIG` / `STDEV` / `VAR` / `LEN` | `COUNT` / `STDDEV` / `VARIANCE` / `LENGTH` (`DISTINCT` kept) |
//! | `LEFT(s, n)` / `RIGHT(s, n)` | `SUBSTR(s, 1, n)` / `SUBSTR(s, -n)` |
//! | `LOG(a)` / `LOG(a, b)` | `LN(a)` / `LN(a, b)` |
//! | `NEWID()` / `GETDATE()` | `UUID()` / `NOW()` |
//! | `ROUND(a, b)` | `ROUND(CAST(a AS DOUBLE), b)` |
//! | `SQUARE(a)` | `((a)*(a))` |
//! | `DATEADD(d\|dd\|day, n, CAST(x AS DATE))` / `DATEADD(…, n, x)` | `DATE_ADD(x, n)` / `DATE_ADD(CAST(x AS DATE), n)` |
//! | `DATEADD(m\|mm\|month, n, …)` | `ADD_MONTHS(…, n)`, the date as for `DATE_ADD` |
//! | `DATEADD(yy\|yyyy\|year, n, …)` | `ADD_MONTHS(…, 12 * n)` |
//! | `DATEDIFF(d\|dd\|day, s, e)` | `DATEDIFF(CAST(e AS DATE), CAST(s AS DATE))` |
//! | `DATEDIFF(yy\|yyyy\|year, s, e)` | `(YEAR(CAST(e AS DATE)) - YEAR(CAST(s AS DATE)))` |
//! | `DATEDIFF(m\|mm\|month, s, e)` | `INT_MONTHS_BETWEEN(CAST(e AS DATE), CAST(s AS DATE))` |
//! | `DATEFROMPARTS(y, m, d)` | `to_timestamp(CONCAT(CAST(y AS VARCHAR),'-',CAST(m AS VARCHAR),'-',CAST(d AS VARCHAR)), 'yyyy-M-d')` |
//! | `EOMONTH(d)` | `days_sub(add_months(trunc(CAST(d AS TIMESTAMP), 'MM'),1),1)` |
//! | `YEAR(d)` / `MONTH(d)` / `DAY(d)`, also those the `DATEDIFF` rows write | `YEAR(CAST(d AS DATE))` / … |
//! | `DATEPART(year \| month \| day, d)` | `YEAR(CAST(d AS DATE))` / … (not wrapped again) |
//! | `CAST(a AS DATE)`, also those the rows above write | `CASE TYPEOF(a) WHEN 'TIMESTAMP' THEN CAST(a AS TIMESTAMP) ELSE TO_UTC_TIMESTAMP(CONCAT_WS('-', SUBSTR(CAST(a AS STRING), 1, 4), SUBSTR(CAST(a AS STRING), 5, 2), SUBSTR(CAST(a AS STRING), 7, 2)), 'UTC') END` |
//! | `SELECT DISTINCT a FROM x INTERSECT SELECT DISTINCT a FROM y` | `SELECT t1.a FROM (SELECT DISTINCT a FROM x UNION ALL SELECT DISTINCT a FROM y) AS t1 GROUP BY a HAVING COUNT(*) >= 2` (`hive::intersect`) |
//! | `DATE`, `DATETIME`, `DATETIME2` / `DOUBLE PRECISION` / a bare `CHAR` | `TIMESTAMP` / `DOUBLE` / `CHAR(1)`; other types as written |
//! | a column's `NOT NULL` or `NULL` after `BIGINT`, `BOOLEAN`, `CHAR`, `DECIMAL`, `DOUBLE`, `FLOAT`, `INT`, `INTEGER`, `REAL`, `SMALLINT`, `STRING`, `TIMESTAMP`, `TINYINT` (no length or precision), `VARCHAR(n)` or a type that becomes `TIMESTAMP` | nothing |
//! | a column's `[CONSTRAINT c] DEFAULT GETDATE()` | nothing |
//! | the name `stats` (any table, alias or column) | `_stats` |
//! | a name `location` after a `.` | `` `location` `` |
//! | `ISNUMERIC(a)` | `case when regexp_like(a,'^[\-\+]?([0-9]+\.?[0-9]*\|\.[0-9]+)$') then 1 else 0 end` ([`spelling`]) |
//! | `HASHBYTES('MD5', a)` / `CONVERT(VARBINARY, a, 1)` | `fnv_hash(a)` / `cast(conv(a, 16, 10) as int)` ([`spelling`]) |
//! | `a.dbo.t`, `TOP n` | `a.t`, `LIMIT n` |
//!
//! `ISNULL`, `NVARCHAR`, `TEXT`, `VARCHAR(MAX)` and the other names SqlRender has no impala row
//! for stay as written; so does a string concatenation with `+` (Impala rejects `+` on a
//! string, as it rejects SqlRender's output). Where SqlRender's text replacement writes
//! something other than it means, the rule is applied to the tree instead: `RIGHT(s, a + 1)`
//! is `SUBSTR(s, -(a + 1))` (SqlRender: `-a + 1`), `DATEADD(year, a + 1, d)` is
//! `ADD_MONTHS(…, 12 * (a + 1))` (SqlRender: `12 * a + 1`).
//!
//! Other date parts, `DATEDIFF_BIG`, other `DATEPART`s and every date `CONVERT` stay as written
//! (`date_guard`), so they fail on Impala, as SqlRender's output does.
//!
//! **Statements** ([`statements`], target side, last), each in SqlRender's layout:
//! - `SELECT … INTO t FROM …` → `CREATE TABLE t STORED AS PARQUET AS\nSELECT\n…\nFROM\n…;\n
//!   COMPUTE STATS t`; with a `WITH`, `CREATE TABLE t STORED AS PARQUET\nAS\nWITH … SELECT\n…`.
//! - `CREATE INDEX …`, `DROP INDEX …` → `-- impala does not support indexes`.
//! - `UPDATE STATISTICS t` → `COMPUTE STATS t`.
//! - `DELETE FROM t WHERE c;` → `INSERT OVERWRITE TABLE t SELECT * FROM t WHERE NOT(c)`;
//!   `DELETE FROM t;` → `TRUNCATE TABLE t` (SqlRender's rows end in `;`: without it the
//!   `DELETE` stays, which Impala runs on Kudu tables).
//! - `(SELECT a UNION SELECT b) ORDER BY …` → `SELECT * FROM\n(SELECT a\nUNION\nSELECT b)\nAS t1
//!   ORDER BY …`.
//! - `USE s` stays (`statements::rewrite`).
//!
//! SqlRender's `SELECT … INTO` rows end in `;`, so it leaves an unterminated one as written,
//! which Impala rejects (its grammar has no `SELECT … INTO`); here it gets the same translation
//! as a terminated one. Its statement `INTERSECT` row ends in `;` too (the parenthesised one
//! does not), and an unterminated `INTERSECT` statement stays one, as in SqlRender.

use super::build::{
    cast, mul, named_type, number, paren, pin_to_target, string, string_value, sub, target_func,
};
use super::functions::case;
use super::spark::{command, table_name, writer};
use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use polyglot_sql::expressions::{
    AlterColumnAction, AlterTable, AlterTableAction, Case, ColumnConstraint, ColumnDef,
    ConstraintType, DataType, Delete, Function, Identifier, Literal, Null, Raw, Subquery, UnaryOp,
};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{Dialect, DialectType, Expression};

const IMPALA: TargetDialect = TargetDialect::Impala;

/// What SqlRender writes for `CREATE INDEX` and `DROP INDEX`.
const NO_INDEXES: &str = "-- impala does not support indexes";

/// The pinned calls [`spelling`] writes as SqlRender's text.
const ISNUMERIC: &str = "ISNUMERIC";
pub(super) const VARBINARY: &str = "ohdsi_impala_varbinary";

// ---------------------------------------------------------------------------------------------
// Source side

/// The Impala function, type and name rules (see the module docs), in SqlRender's row order.
pub(crate) fn rewrite(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    // Functions first, while the casts still have their written type: the `DATEADD` rows
    // read a `CAST(x AS DATE)` argument.
    let e = transform_all(e, &|n| {
        Ok(match n {
            Expression::TryCast(c) => Expression::Cast(c),
            Expression::IfFunc(f) => case(f.condition, f.true_value, f.false_value),
            Expression::Function(f) => function(*f),
            // T-SQL `LOG(n)` is the natural log; polyglot parses it as `Ln`.
            Expression::Ln(l) => call("LN", vec![l.this]),
            Expression::Log(l) => match l.base {
                Some(base) => call("LN", vec![l.this, base]),
                None => call("LN", vec![l.this]),
            },
            Expression::Length(u) => call("LENGTH", vec![u.this]),
            // No impala row: `ISNULL` stays (polyglot's Hive pass writes `COALESCE`).
            Expression::Coalesce(c)
                if c.original_name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case("ISNULL")) =>
            {
                call("ISNULL", c.expressions)
            }
            other => other,
        })
    })?;
    // SqlRender's `INTERSECT` rows: the statement row ends in `;`, the parenthesised one not.
    let intersect = |n| match n {
        Expression::Intersect(i) => super::hive::intersect(*i),
        other => Ok(other),
    };
    let e = match e {
        Expression::Intersect(mut i) if !ctx.terminated => {
            let left = std::mem::replace(&mut i.left, Expression::Null(Null));
            i.left = transform_all(left, &intersect)?;
            let right = std::mem::replace(&mut i.right, Expression::Null(Null));
            i.right = transform_all(right, &intersect)?;
            Expression::Intersect(i)
        }
        other => transform_all(other, &intersect)?,
    };
    // SqlRender's `DAY(@date)`, `MONTH(@date)` and `YEAR(@date)` rows, on every such call,
    // including those its `DATEDIFF` rows wrote.
    let e = transform_all(e, &|n| {
        Ok(match n {
            Expression::Year(u) => date_of("YEAR", u.this),
            Expression::Month(u) => date_of("MONTH", u.this),
            Expression::Day(u) => date_of("DAY", u.this),
            Expression::Function(f) if f.args.len() == 1 && part_call(&f.name).is_some() => {
                let name = part_call(&f.name).unwrap_or_default();
                let Some(x) = f.args.into_iter().next() else {
                    unreachable!("one argument")
                };
                date_of(name, x)
            }
            other => other,
        })
    })?;
    // Then its `DATEPART` rows, then its `CAST(@a AS DATE)` row, on every cast to `DATE` the
    // rows above wrote too.
    let e = transform_all(e, &|n| {
        Ok(match n {
            // `DATEPART(year | month | day, d)`, which `date_guard` names `DATE_PART`.
            Expression::Function(f)
                if f.name.eq_ignore_ascii_case("DATE_PART") && f.args.len() == 2 =>
            {
                match part(&f.args[0]) {
                    Some(p) => date_of(p.call(), f.args[1].clone()),
                    None => Expression::Function(f),
                }
            }
            other => other,
        })
    })?;
    let e = transform_all(e, &|n| {
        Ok(match n {
            Expression::Cast(c) if c.to == DataType::Date && c.inferred_type.is_none() => {
                date_cast(c.this)
            }
            other => other,
        })
    })?;
    transform_all(e, &|n| {
        Ok(match n {
            Expression::Cast(mut c) if !is_pinned(&c.to, &c.inferred_type) => {
                impala_type(&mut c.to);
                c.inferred_type = Some(c.to.clone());
                Expression::Cast(c)
            }
            Expression::DataType(mut t) => {
                impala_type(&mut t);
                Expression::DataType(t)
            }
            Expression::CreateTable(mut c) => {
                c.columns.iter_mut().for_each(column);
                Expression::CreateTable(c)
            }
            Expression::AlterTable(mut a) => {
                for action in &mut a.actions {
                    match action {
                        AlterTableAction::AddColumn { column: c, .. } => column(c),
                        AlterTableAction::AlterColumn {
                            action:
                                AlterColumnAction::SetDataType {
                                    data_type,
                                    nullable,
                                    ..
                                },
                            ..
                        } => {
                            if nullable.is_some() && drops_nullability(data_type) {
                                *nullable = None;
                            }
                            impala_type(data_type);
                        }
                        _ => {}
                    }
                }
                Expression::AlterTable(a)
            }
            Expression::Identifier(mut i) => {
                stats(&mut i);
                Expression::Identifier(i)
            }
            Expression::Alias(mut a) => {
                stats(&mut a.alias);
                Expression::Alias(a)
            }
            Expression::Select(mut s) => {
                if let Some(w) = s.with.as_mut() {
                    w.ctes.iter_mut().for_each(|c| stats(&mut c.alias));
                }
                Expression::Select(s)
            }
            Expression::Column(mut c) => {
                stats(&mut c.name);
                if let Some(t) = c.table.as_mut() {
                    stats(t);
                    location(&mut c.name);
                }
                Expression::Column(c)
            }
            // A call no rule rewrote stays as written: SqlRender has no row for it, and
            // polyglot's Hive pass would respell it (`CEILING` → `CEIL`, `ISNULL` →
            // `COALESCE`, `STRING_AGG` → …).
            Expression::Function(mut f) => {
                pin_to_target(&mut f, IMPALA);
                Expression::Function(f)
            }
            Expression::Ceil(c) if c.decimals.is_none() && c.to.is_none() => {
                call("CEILING", vec![c.this])
            }
            Expression::Table(mut t) => {
                stats(&mut t.name);
                if let Some(a) = t.alias.as_mut() {
                    stats(a);
                }
                if t.schema.is_some() {
                    location(&mut t.name);
                }
                Expression::Table(t)
            }
            other => other,
        })
    })
}

fn call(name: &str, args: Vec<Expression>) -> Expression {
    target_func(IMPALA, name, args)
}

/// `f` renamed to `name` and written as is for Impala, keeping its other fields (`DISTINCT`).
fn renamed(mut f: Function, name: &str) -> Expression {
    f.name = name.to_string();
    pin_to_target(&mut f, IMPALA);
    Expression::Function(Box::new(f))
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
            call("fnv_hash", vec![a[1].clone()])
        }
        ("CONVERT", 3)
            if matches!(&a[0], Expression::DataType(DataType::VarBinary { .. }))
                && is_number(&a[2], "1") =>
        {
            call(VARBINARY, vec![a[1].clone()])
        }
        ("ISNULL", 2) => renamed(f, "ISNULL"),
        ("GETDATE", 0) => call("NOW", vec![]),
        ("NEWID", 0) => call("UUID", vec![]),
        ("COUNT_BIG", 1) => renamed(f, "COUNT"),
        ("STDEV", 1) => renamed(f, "STDDEV"),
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
            let text = |e: &Expression| cast(e.clone(), named_type("VARCHAR"));
            let parts = vec![
                text(&a[0]),
                string("-"),
                text(&a[1]),
                string("-"),
                text(&a[2]),
            ];
            call(
                "to_timestamp",
                vec![call("CONCAT", parts), string("yyyy-M-d")],
            )
        }
        ("EOMONTH", 1) => {
            let month = call(
                "trunc",
                vec![cast(a[0].clone(), named_type("TIMESTAMP")), string("MM")],
            );
            call(
                "days_sub",
                vec![call("add_months", vec![month, number(1)]), number(1)],
            )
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
        _ => Expression::Function(Box::new(f)),
    }
}

/// The date parts SqlRender's impala rules translate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Year,
    Month,
    Day,
}

impl Part {
    fn call(self) -> &'static str {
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

/// `YEAR`, `MONTH` or `DAY` for a call of that name (any case), which SqlRender's rows wrap.
fn part_call(name: &str) -> Option<&'static str> {
    ["YEAR", "MONTH", "DAY"]
        .into_iter()
        .find(|p| name.eq_ignore_ascii_case(p))
}

fn as_date(e: Expression) -> Expression {
    cast(e, DataType::Date)
}

/// `name(CAST(x AS DATE))`, which no later row wraps again.
fn date_of(name: &str, x: Expression) -> Expression {
    call(name, vec![as_date(x)])
}

/// SqlRender's `DATEADD` rows: the date of `CAST(x AS DATE)` is `x`, any other date is cast to
/// `DATE`.
fn date_add(part: Part, n: Expression, d: Expression) -> Expression {
    let d = match d {
        Expression::Cast(c) if c.to == DataType::Date => c.this,
        other => as_date(other),
    };
    match part {
        Part::Day => call("DATE_ADD", vec![d, n]),
        Part::Month => call("ADD_MONTHS", vec![d, n]),
        Part::Year => call("ADD_MONTHS", vec![d, mul(number(12), operand(n))]),
    }
}

/// SqlRender's `DATEDIFF` rows.
fn date_diff(part: Part, start: Expression, end: Expression) -> Expression {
    match part {
        Part::Day => call("DATEDIFF", vec![as_date(end), as_date(start)]),
        Part::Year => paren(sub(
            call("YEAR", vec![as_date(end)]),
            call("YEAR", vec![as_date(start)]),
        )),
        Part::Month => call("INT_MONTHS_BETWEEN", vec![as_date(end), as_date(start)]),
    }
}

/// SqlRender's `CAST(@a AS DATE)` row: a value of type `TIMESTAMP` as such, anything else read
/// as `yyyyMMdd` text.
fn date_cast(x: Expression) -> Expression {
    let text = || cast(x.clone(), named_type("STRING"));
    let piece = |from: i64, len: i64| call("SUBSTR", vec![text(), number(from), number(len)]);
    let parts = call(
        "CONCAT_WS",
        vec![string("-"), piece(1, 4), piece(5, 2), piece(7, 2)],
    );
    Expression::Case(Box::new(Case {
        operand: Some(call("TYPEOF", vec![x.clone()])),
        whens: vec![(
            string("TIMESTAMP"),
            cast(x.clone(), named_type("TIMESTAMP")),
        )],
        else_: Some(call("TO_UTC_TIMESTAMP", vec![parts, string("UTC")])),
        comments: Vec::new(),
        inferred_type: None,
    }))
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

/// A type a rule named (pinned by `build::cast`) or one already written for Impala.
fn is_pinned(to: &DataType, inferred: &Option<DataType>) -> bool {
    matches!((to, inferred), (DataType::Custom { name }, Some(DataType::Custom { name: pinned })) if name == pinned)
}

/// A type as SqlRender's impala rows leave it: `DATE`, `DATETIME`, `DATETIME2` →
/// `TIMESTAMP`, `DOUBLE PRECISION` → `DOUBLE`, a bare `CHAR` → `CHAR(1)`, any other type as
/// written (pinned, so polyglot's Hive pass cannot respell it).
fn impala_type(t: &mut DataType) {
    if let Some(name) = written(t) {
        *t = named_type(&name);
    }
}

/// The spelling of `t` after SqlRender's impala type rows (see [`impala_type`]).
fn written(t: &DataType) -> Option<String> {
    let len = |l: &Option<u32>| l.map(|n| format!("({n})")).unwrap_or_default();
    Some(match t {
        DataType::Custom { name } => match name.to_ascii_uppercase().as_str() {
            "DATETIME" | "DATETIME2" | "DATE" => "TIMESTAMP".to_string(),
            "DOUBLE PRECISION" => "DOUBLE".to_string(),
            "CHAR" => "CHAR(1)".to_string(),
            _ => name.clone(),
        },
        DataType::Text => "TEXT".to_string(),
        DataType::Bit { length } => format!("BIT{}", len(length)),
        DataType::Date => "TIMESTAMP".to_string(),
        DataType::Timestamp {
            timezone: false, ..
        } => "TIMESTAMP".to_string(),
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
        DataType::Float {
            precision, scale, ..
        } => match (precision, scale) {
            (Some(p), Some(s)) => format!("FLOAT({p}, {s})"),
            (Some(p), None) => format!("FLOAT({p})"),
            _ => "FLOAT".to_string(),
        },
        DataType::Double { .. } => "DOUBLE".to_string(),
        DataType::Decimal { precision, scale } => match (precision, scale) {
            (Some(p), Some(s)) => format!("DECIMAL({p}, {s})"),
            (Some(p), None) => format!("DECIMAL({p})"),
            _ => "DECIMAL".to_string(),
        },
        DataType::Char { length: None } => "CHAR(1)".to_string(),
        DataType::Char { length: Some(n) } => format!("CHAR({n})"),
        DataType::VarChar { length, .. } if !super::types::is_varchar_max(t) => {
            format!("VARCHAR{}", len(length))
        }
        DataType::String { length } => format!("STRING{}", len(length)),
        ty => {
            let text = polyglot_sql::generate_data_type(ty, DialectType::TSQL)
                .ok()?
                .to_ascii_uppercase();
            let word: String = text
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            match word.as_str() {
                "DATETIME" | "DATETIME2" => "TIMESTAMP".to_string(),
                _ => text,
            }
        }
    })
}

/// SqlRender's column rules: its types, the `<type> NOT NULL` / `<type> NULL` rows (see
/// [`drops_nullability`]) and the `[CONSTRAINT c] DEFAULT NOW()` rows.
fn column(col: &mut ColumnDef) {
    stats(&mut col.name);
    // `INTEGER NOT NULL` → `INT`; there is no `INTEGER NULL` row.
    let integer = matches!(
        col.data_type,
        DataType::Int {
            length: None,
            integer_spelling: true
        }
    );
    if integer && col.nullable == Some(false) {
        col.data_type = DataType::Int {
            length: None,
            integer_spelling: false,
        };
        drop_nullability(col);
    } else if !integer && drops_nullability(&col.data_type) {
        drop_nullability(col);
    }
    impala_type(&mut col.data_type);
    let is_now = |e: &Expression| matches!(e, Expression::Function(f) if f.name.eq_ignore_ascii_case("NOW") && f.args.is_empty());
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

fn drop_nullability(col: &mut ColumnDef) {
    col.nullable = None;
    col.constraints
        .retain(|k| !matches!(k, ColumnConstraint::NotNull | ColumnConstraint::Null));
    col.constraint_order
        .retain(|k| !matches!(k, ConstraintType::NotNull | ConstraintType::Null));
}

/// Whether SqlRender's `<type> NOT NULL` / `<type> NULL` rows drop a column's nullability:
/// `BIGINT`, `BOOLEAN`, `CHAR`, `DECIMAL`, `DOUBLE` (also `DOUBLE PRECISION`, which its rows
/// make `DOUBLE` first), `FLOAT`, `INT`, `REAL`, `SMALLINT`, `STRING`, `TIMESTAMP` and
/// `TINYINT` without a length or precision (`INTEGER`: see [`column`]), `VARCHAR(n)`, and `DATE`, `DATETIME` and
/// `DATETIME2`, which its rows make `TIMESTAMP` first.
fn drops_nullability(t: &DataType) -> bool {
    match t {
        DataType::Char { length: None } => true,
        DataType::Char { .. } => false,
        DataType::Double { .. } => true,
        DataType::VarChar { length, .. } => length.is_some() || super::types::is_varchar_max(t),
        _ => written(t).is_some_and(|w| {
            w.starts_with("VARCHAR(")
                || matches!(
                    w.as_str(),
                    "BIGINT"
                        | "BOOLEAN"
                        | "DECIMAL"
                        | "FLOAT"
                        | "INT"
                        | "REAL"
                        | "SMALLINT"
                        | "STRING"
                        | "TIMESTAMP"
                        | "TINYINT"
                )
        }),
    }
}

/// SqlRender's `stats` → `_stats` row (a word, not text in a string).
fn stats(i: &mut Identifier) {
    if !i.quoted && i.name.eq_ignore_ascii_case("stats") {
        i.name = "_stats".to_string();
    }
}

/// SqlRender's `.location` → ``.`location` `` row.
fn location(i: &mut Identifier) {
    if !i.quoted && i.name.eq_ignore_ascii_case("location") {
        i.name = "location".to_string();
        i.quoted = true;
    }
}

// ---------------------------------------------------------------------------------------------
// Target side

/// SqlRender's text for the pinned calls (`ISNUMERIC`, `CONVERT(VARBINARY, a, 1)`), and an
/// unrendered parameter as `@name`.
pub(crate) fn spelling(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let d = writer(ctx)?;
    transform_all(e, &|n| match n {
        // `FROM a, b` as written (polyglot's Hive generator prints `a CROSS JOIN b`).
        Expression::Select(mut s) => {
            super::spark::comma_joins(&mut s);
            Ok(Expression::Select(s))
        }
        // An unrendered SqlRender parameter (the only named parameter in the T-SQL input,
        // `ohdsi_dialect::protect_params`) stays `@name`; polyglot's Hive pass makes it
        // `${name}`, a Hive variable.
        Expression::Parameter(p) if p.name.is_some() => Ok(Expression::Raw(Raw {
            sql: format!("@{}", p.name.unwrap_or_default()),
        })),
        Expression::Function(f) if f.name == ISNUMERIC && f.args.len() == 1 => {
            let x = d.generate(&f.args[0])?;
            Ok(Expression::Raw(Raw {
                sql: format!(
                    "case when regexp_like({x},'^[\\-\\+]?([0-9]+\\.?[0-9]*|\\.[0-9]+)$') \
                     then 1 else 0 end"
                ),
            }))
        }
        // A type as written: polyglot's Hive generator respells some names (`NVARCHAR(n)` →
        // `STRING`, `BIT` → `BOOLEAN`).
        Expression::Cast(c) if respelled(&c.to, &d)? => {
            let DataType::Custom { name } = &c.to else {
                unreachable!("checked by respelled")
            };
            Ok(Expression::Raw(Raw {
                sql: format!("CAST({} AS {name})", d.generate(&c.this)?),
            }))
        }
        Expression::Function(f) if f.name == VARBINARY && f.args.len() == 1 => {
            let x = d.generate(&f.args[0])?;
            Ok(Expression::Raw(Raw {
                sql: format!("cast(conv({x}, 16, 10) as int)"),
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
        Expression::CreateTable(mut ct) if ct.as_select.is_some() && ct.columns.is_empty() => {
            super::spark::take_property(&mut ct, super::temp_tables::EMULATED_TEMP);
            command(create_table_as(*ct, &d)?)
        }
        Expression::AlterTable(a) if alter_column(&a).is_some() => {
            let Some((name, data_type, nullable)) = alter_column(&a) else {
                unreachable!("checked above")
            };
            let ty = match data_type {
                DataType::Custom { name } => name.clone(),
                other => d.generate(&Expression::DataType(other.clone()))?,
            };
            let null = match nullable {
                Some(false) => " NOT NULL",
                Some(true) => " NULL",
                None => "",
            };
            command(format!(
                "ALTER TABLE {} ALTER COLUMN {} {ty}{null}",
                table_name(&a.name, &d)?,
                d.generate(&Expression::Identifier(name.clone()))?
            ))
        }
        e @ (Expression::CreateTable(_) | Expression::AlterTable(_)) => types_as_written(e, &d),
        Expression::CreateIndex(_) | Expression::DropIndex(_) => command(NO_INDEXES.to_string()),
        // `UPDATE STATISTICS`, which `statements::rewrite` makes an `ANALYZE`.
        Expression::Analyze(a) => match a.this.as_deref() {
            Some(t) => command(format!("COMPUTE STATS {}", d.generate(t)?)),
            None => Ok(Expression::Analyze(a)),
        },
        // SqlRender's `DELETE` rows end in `;`.
        Expression::Delete(x) if ctx.terminated && is_plain(&x) => delete(*x, &d),
        Expression::Subquery(q) => match union_order_by(&q, &d)? {
            Some(text) => command(text),
            None => Ok(Expression::Subquery(q)),
        },
        other => Ok(other),
    }
}

/// The column, type and nullability of an `ALTER TABLE t ALTER COLUMN c <type> [[NOT] NULL]`
/// with nothing else, which SqlRender keeps (polyglot's Hive generator writes `CHANGE COLUMN c c
/// <type>`).
fn alter_column(a: &AlterTable) -> Option<(&Identifier, &DataType, Option<bool>)> {
    match a.actions.as_slice() {
        [AlterTableAction::AlterColumn {
            name,
            action:
                AlterColumnAction::SetDataType {
                    data_type,
                    using: None,
                    collate: None,
                    nullable,
                },
            use_modify_keyword: false,
        }] => Some((name, data_type, *nullable)),
        _ => None,
    }
}

/// Whether polyglot's Hive generator prints the type `t` (as [`impala_type`] wrote it)
/// differently.
pub(super) fn respelled(t: &DataType, d: &Dialect) -> polyglot_sql::Result<bool> {
    Ok(match t {
        DataType::Custom { name } => d.generate(&Expression::DataType(t.clone()))? != *name,
        _ => false,
    })
}

/// Placeholder type name for [`types_as_written`]; printed as is by the generator.
pub(super) const TYPE_PLACEHOLDER: &str = "ohdsi_impala_type_";

/// A `CREATE TABLE` or `ALTER TABLE` whose column types the generator would respell (see
/// [`respelled`]), printed with each such type as written; any other statement unchanged.
pub(super) fn types_as_written(e: Expression, d: &Dialect) -> polyglot_sql::Result<Expression> {
    let names = std::cell::RefCell::new(Vec::<String>::new());
    let failed = std::cell::Cell::new(None);
    let placeholder = |t: &mut DataType| match respelled(t, d) {
        Ok(true) => {
            let DataType::Custom { name } = std::mem::replace(t, DataType::Unknown) else {
                unreachable!("checked by respelled")
            };
            let mut names = names.borrow_mut();
            *t = named_type(&format!("{TYPE_PLACEHOLDER}{}_", names.len()));
            names.push(name);
        }
        Ok(false) => {}
        Err(err) => failed.set(Some(err)),
    };
    let e = match e {
        Expression::CreateTable(mut ct) => {
            ct.columns
                .iter_mut()
                .for_each(|c| placeholder(&mut c.data_type));
            Expression::CreateTable(ct)
        }
        Expression::AlterTable(mut a) => {
            for action in &mut a.actions {
                if let AlterTableAction::AddColumn { column, .. } = action {
                    placeholder(&mut column.data_type);
                }
            }
            Expression::AlterTable(a)
        }
        other => other,
    };
    if let Some(err) = failed.take() {
        return Err(err);
    }
    let names = names.into_inner();
    if names.is_empty() {
        return Ok(e);
    }
    let mut text = d.generate(&e)?;
    for (i, name) in names.iter().enumerate() {
        text = text.replace(&format!("{TYPE_PLACEHOLDER}{i}_"), name);
    }
    command(text)
}

/// SqlRender's `(SELECT @a UNION SELECT @b) ORDER BY` row: `(<a> UNION <b>) ORDER BY …` →
/// `SELECT * FROM\n(<a>\nUNION\n<b>)\nAS t1 ORDER BY …`, for a statement that is a
/// parenthesised `UNION` (not `UNION ALL` after its first `SELECT`) with an `ORDER BY` only.
fn union_order_by(q: &Subquery, d: &Dialect) -> polyglot_sql::Result<Option<String>> {
    let Expression::Union(u) = &q.this else {
        return Ok(None);
    };
    if q.alias.is_some() || q.order_by.is_none() || q.limit.is_some() || q.offset.is_some() {
        return Ok(None);
    }
    let mut first = &u.left;
    while let Expression::Union(inner) = first {
        first = &inner.left;
    }
    if !matches!(first, Expression::Select(_)) {
        return Ok(None);
    }
    let union = d.generate(&q.this)?;
    let first = d.generate(first)?;
    let full = d.generate(&Expression::Subquery(Box::new(q.clone())))?;
    let rest = union
        .strip_prefix(&first)
        .and_then(|r| r.strip_prefix(" UNION SELECT "));
    let tail = full.strip_prefix(&format!("({union})"));
    Ok(match (rest, tail) {
        (Some(rest), Some(tail)) => Some(format!(
            "SELECT * FROM\n({first}\nUNION\nSELECT {rest})\nAS t1{tail}"
        )),
        _ => None,
    })
}

/// A `CREATE TABLE … AS`, made from `SELECT … INTO` (see the module docs).
fn create_table_as(
    mut ct: polyglot_sql::expressions::CreateTable,
    d: &Dialect,
) -> polyglot_sql::Result<String> {
    let name = table_name(&ct.name, d)?;
    let Some(query) = ct.as_select.take() else {
        return Err(polyglot_sql::Error::Internal(
            "CREATE TABLE without AS".into(),
        ));
    };
    let body = super::hive::layout(&query, d)?;
    let head = if has_with(&query) {
        format!("CREATE TABLE {name} STORED AS PARQUET\nAS\n")
    } else {
        format!("CREATE TABLE {name} STORED AS PARQUET AS\n")
    };
    Ok(format!("{head}{body};\nCOMPUTE STATS {name}"))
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

/// A `DELETE FROM t [WHERE c]` with nothing else, the shape SqlRender's rows read.
fn is_plain(x: &Delete) -> bool {
    x.alias.is_none()
        && x.using.is_empty()
        && x.output.is_none()
        && x.with.is_none()
        && x.limit.is_none()
        && x.order_by.is_none()
        && x.returning.is_empty()
        && x.tables.is_empty()
}

/// SqlRender's `DELETE` rows: `TRUNCATE TABLE t`, or the rows that stay written back.
fn delete(x: Delete, d: &Dialect) -> polyglot_sql::Result<Expression> {
    let name = table_name(&x.table, d)?;
    match x.where_clause {
        None => command(format!("TRUNCATE TABLE {name}")),
        Some(w) => {
            let cond = d.generate(&w.this)?;
            command(format!(
                "INSERT OVERWRITE TABLE {name} SELECT * FROM {name} WHERE NOT({cond})"
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::tr;
    use crate::dialect::TargetDialect;

    fn impala(sql: &str) -> String {
        tr(sql, TargetDialect::Impala)
    }

    /// SqlRender's `CAST(@a AS DATE)` text for `x`.
    fn date(x: &str) -> String {
        format!(
            "CASE TYPEOF({x}) WHEN 'TIMESTAMP' THEN CAST({x} AS TIMESTAMP) ELSE \
             TO_UTC_TIMESTAMP(CONCAT_WS('-', SUBSTR(CAST({x} AS STRING), 1, 4), \
             SUBSTR(CAST({x} AS STRING), 5, 2), SUBSTR(CAST({x} AS STRING), 7, 2)), 'UTC') END"
        )
    }

    /// Types and nullability as SqlRender writes them (its spacing aside): its type rows, and
    /// every other type as written, also those polyglot's Hive writer would respell.
    #[test]
    fn column_types() {
        assert_eq!(
            impala(
                "CREATE TABLE t (a INT NOT NULL, b BIGINT NULL, c INTEGER NOT NULL, \
                 e DATE NOT NULL, f DATETIME2, g CHAR, h CHAR(5) NOT NULL, \
                 i DOUBLE PRECISION NOT NULL, j NVARCHAR(10), k VARCHAR(MAX) NOT NULL, \
                 l DECIMAL(10,2) NOT NULL, m BIT, n TEXT, o DATETIME DEFAULT GETDATE());"
            ),
            "CREATE TABLE t (a INT, b BIGINT, c INT, e TIMESTAMP, f TIMESTAMP, g CHAR(1), \
             h CHAR(5) NOT NULL, i DOUBLE, j NVARCHAR(10), k VARCHAR(MAX), \
             l DECIMAL(10, 2) NOT NULL, m BIT, n TEXT, o TIMESTAMP);"
        );
        assert_eq!(
            impala(
                "SELECT CAST(a AS VARCHAR), CAST(b AS CHAR), CAST(c AS DATETIME), \
                 CAST(d AS NVARCHAR(10)), CAST(e AS BIT), TRY_CAST(f AS INT) FROM t;"
            ),
            "SELECT CAST(a AS VARCHAR), CAST(b AS CHAR(1)), CAST(c AS TIMESTAMP), \
             CAST(d AS NVARCHAR(10)), CAST(e AS BIT), CAST(f AS INT) FROM t;"
        );
        assert_eq!(
            impala("ALTER TABLE t ADD c DATETIME NOT NULL;"),
            "ALTER TABLE t ADD c TIMESTAMP;"
        );
        assert_eq!(
            impala("ALTER TABLE t ALTER COLUMN a NVARCHAR(20) NOT NULL;"),
            "ALTER TABLE t ALTER COLUMN a NVARCHAR(20) NOT NULL;"
        );
    }

    /// The function rows, with `DISTINCT` kept on renamed aggregates; a call without a row
    /// stays as written.
    #[test]
    fn functions() {
        assert_eq!(
            impala(
                "SELECT COUNT_BIG(DISTINCT a), STDEV(DISTINCT b), VAR(c), ISNULL(a, b), \
                 CEILING(c), LEN(d) FROM t;"
            ),
            "SELECT COUNT(DISTINCT a), STDDEV(DISTINCT b), VARIANCE(c), ISNULL(a, b), \
             CEILING(c), LENGTH(d) FROM t;"
        );
        assert_eq!(
            impala(
                "SELECT CHARINDEX('a', b), LEFT(b, 2), RIGHT(b, a + 1), SQUARE(a), \
                 ROUND(a, 2), LOG(a), LOG(a, 2), NEWID(), GETDATE(), IIF(a > 1, 'x', 'y') \
                 FROM t;"
            ),
            "SELECT INSTR(b, 'a'), SUBSTR(b, 1, 2), SUBSTR(b, -(a + 1)), ((a) * (a)), \
             ROUND(CAST(a AS DOUBLE), 2), LN(a), LN(a, 2), UUID(), NOW(), \
             CASE WHEN a > 1 THEN 'x' ELSE 'y' END FROM t;"
        );
        assert_eq!(
            impala(
                "SELECT ISNUMERIC(a), HASHBYTES('MD5', a), CONVERT(VARBINARY, a, 1), \
                 DATEFROMPARTS(y, m, d), EOMONTH(d) FROM t;"
            ),
            "SELECT case when regexp_like(a,'^[\\-\\+]?([0-9]+\\.?[0-9]*|\\.[0-9]+)$') then 1 \
             else 0 end, fnv_hash(a), cast(conv(a, 16, 10) as int), \
             to_timestamp(CONCAT(CAST(y AS VARCHAR), '-', CAST(m AS VARCHAR), '-', \
             CAST(d AS VARCHAR)), 'yyyy-M-d'), \
             days_sub(add_months(trunc(CAST(d AS TIMESTAMP), 'MM'), 1), 1) FROM t;"
        );
    }

    /// The date rows: every date read through SqlRender's `CAST(@a AS DATE)` row, including
    /// the casts the other rows write, nested where SqlRender nests them.
    #[test]
    fn dates() {
        assert_eq!(
            impala(
                "SELECT DATEADD(day, 1, CAST(d AS DATE)), DATEADD(year, a + 1, CAST(d AS DATE)), \
                 DATEADD(month, 1, d) FROM t;"
            ),
            format!(
                "SELECT DATE_ADD(d, 1), ADD_MONTHS(d, 12 * (a + 1)), ADD_MONTHS({}, 1) FROM t;",
                date("d")
            )
        );
        assert_eq!(
            impala("SELECT YEAR(d), DATEPART(month, d), CAST('20000101' AS DATE) FROM t;"),
            format!(
                "SELECT YEAR({}), MONTH({}), {} FROM t;",
                date("d"),
                date("d"),
                date("'20000101'")
            )
        );
        assert_eq!(
            impala("SELECT DATEDIFF(day, a, b), DATEDIFF(year, a, b) FROM t;"),
            format!(
                "SELECT DATEDIFF({}, {}), (YEAR({}) - YEAR({})) FROM t;",
                date("b"),
                date("a"),
                date(&date("b")),
                date(&date("a"))
            )
        );
    }

    /// `+` stays `+`, a quote in a literal is a `CONCAT`, parameters stay `@p`.
    #[test]
    fn concat_and_parameters() {
        assert_eq!(
            impala("SELECT 'a' + c, @p FROM t WHERE x = @y AND b = 'it''s';"),
            "SELECT 'a' + c, @p FROM t WHERE x = @y AND b = CONCAT('it','\\047','s');"
        );
    }

    /// `stats` → `_stats`, `.location` → ``.`location` ``; a comma join stays one.
    #[test]
    fn names() {
        assert_eq!(
            impala("SELECT stats.a, l.location FROM s.location l JOIN stats ON 1 = 1, u;"),
            "SELECT _stats.a, l.`location` FROM s.`location` AS l JOIN _stats ON 1 = 1, u;"
        );
        assert_eq!(
            impala("WITH stats AS (SELECT 1 AS a) SELECT a AS stats FROM stats;"),
            "WITH _stats AS (SELECT 1 AS a) SELECT a AS _stats FROM _stats;"
        );
        assert_eq!(impala("USE cdm;"), "USE cdm;");
    }

    #[test]
    fn statements() {
        assert_eq!(
            impala("WITH c1 AS (SELECT a FROM x) SELECT a INTO #t FROM c1, y;"),
            "CREATE TABLE abcdefght STORED AS PARQUET\nAS\nWITH c1 AS (SELECT a FROM x) \
             SELECT\na\nFROM\nc1, y;\nCOMPUTE STATS abcdefght;"
        );
        assert_eq!(
            impala("SELECT a INTO t2;"),
            "CREATE TABLE t2 STORED AS PARQUET AS\nSELECT\na;\nCOMPUTE STATS t2;"
        );
        assert_eq!(
            impala("DELETE FROM s.t WHERE a = 1 AND b = 2; DELETE FROM t;"),
            "INSERT OVERWRITE TABLE s.t SELECT * FROM s.t WHERE NOT(a = 1 AND b = 2);\n\
             TRUNCATE TABLE t;"
        );
        assert_eq!(
            impala("CREATE INDEX i ON t (a); DROP INDEX i ON t; UPDATE STATISTICS s.t;"),
            "-- impala does not support indexes;\n-- impala does not support indexes;\n\
             COMPUTE STATS s.t;"
        );
        assert_eq!(
            impala("(SELECT a FROM b UNION SELECT a FROM c) ORDER BY a;"),
            "SELECT * FROM\n(SELECT a FROM b\nUNION\nSELECT a FROM c)\nAS t1 ORDER BY a;"
        );
        // `UNION ALL` has no row.
        assert_eq!(
            impala("(SELECT a FROM b UNION ALL SELECT a FROM c) ORDER BY a;"),
            "(SELECT a FROM b UNION ALL SELECT a FROM c) ORDER BY a;"
        );
        assert_eq!(
            impala("SELECT DISTINCT a FROM t INTERSECT SELECT DISTINCT a FROM s;"),
            "SELECT t1.a FROM (SELECT DISTINCT a FROM t UNION ALL SELECT DISTINCT a FROM s) \
             AS t1 GROUP BY a HAVING COUNT(*) >= 2;"
        );
    }
}
