//! Oracle. SqlRender writes Oracle SQL by text replacement; the rules below are its oracle
//! rows of `replacementPatterns.csv` applied to the parse tree. polyglot's tsql → Oracle pass
//! does a little of it already (`TOP` → `FETCH FIRST n ROWS ONLY`, `EXCEPT` → `MINUS`, no `AS`
//! before a table alias); every function and type rule is written here, because polyglot's
//! own respellings differ from SqlRender's (`RAND()` → `DBMS_RANDOM.VALUE()`, `LOG(a)` →
//! `LN(a)`, `FLOAT` → `DOUBLE PRECISION`, `BIGINT` → `INT`, …).
//!
//! **Temp tables** are emulated (`TempStrategy::Emulated`, see `temp_tables`): `#name` →
//! `<schema>.<session id>name`, and `CREATE TABLE #t` first drops any table of that name
//! ([`statements`]). Names are SqlRender's exactly, never shortened (see `temp_tables`); a
//! global temp name (`##t`) stays as written.
//!
//! **Functions and types** ([`rewrite`], source side), as SqlRender writes them:
//!
//! | T-SQL | Oracle |
//! |---|---|
//! | `DATEADD(second\|minute\|hour\|day, n, d)` | `(d + NUMTODSINTERVAL(n, 'second'))`, … |
//! | `DATEADD(month, n, d)` / `DATEADD(year, n, d)` | `ADD_MONTHS(d, n)` / `ADD_MONTHS(d, 12 * n)` |
//! | `DATEDIFF(hour\|minute\|second, s, e)` | `ROUND((TRUNC(CAST(e AS DATE), 'HH24') - TRUNC(CAST(s AS DATE), 'HH24')) * 24)`, `… 'MI') … * 1440)`, `ROUND((CAST(e AS DATE) - CAST(s AS DATE)) * 86400)`: SQL Server's boundary count, SqlRender's rule since 1.20.0 (see [`date_diff`]) |
//! | `DATEDIFF(day, s, e)` | `CEIL(CAST(e AS DATE) - CAST(s AS DATE))` |
//! | `DATEDIFF(month, s, e)` | `MONTHS_BETWEEN(CAST(e AS DATE), CAST(s AS DATE))` |
//! | `DATEDIFF(year, s, e)` | `(EXTRACT(YEAR FROM CAST(e AS DATE)) - EXTRACT(YEAR FROM CAST(s AS DATE)))` |
//! | `YEAR(d)`, `MONTH(d)`, `DAY(d)`, `DATEPART(YEAR\|MONTH\|DAY, d)` | `EXTRACT(YEAR FROM d)`, … |
//! | `GETDATE()` | `SYSDATE` |
//! | `CONVERT(DATE, a)` | `TO_DATE(a, 'YYYYMMDD')` |
//! | `CONVERT(VARCHAR, d, 112)` | `TO_CHAR(d, 'YYYYMMDD')` |
//! | `CAST(s AS DATE)`, `s` a string literal, a `+` concatenation starting or ending in one, or `CONCAT(…)` | `TO_DATE(s, 'YYYYMMDD')` |
//! | `CAST(a AS VARCHAR)` (no length) | `TO_CHAR(a)` |
//! | `DATEFROMPARTS(y, m, d)` | `TO_DATE(TO_CHAR(y,'0000')\|\|'-'\|\|TO_CHAR(m,'00')\|\|'-'\|\|TO_CHAR(d,'00'), 'YYYY-MM-DD')` |
//! | `DATETIMEFROMPARTS(y, m, d, h, mi, s, ms)` | the same with ` h:mi:s`, `'YYYY-MM-DD HH24:MI:SS'` |
//! | `EOMONTH(d)` | `TO_DATE(to_char(last_day(d),'YYYY-MM-DD')\|\|' 23:59:59','YYYY-MM-DD HH24:MI:SS')` |
//! | `ISNULL(a, b)` | `NVL(a, b)` |
//! | `IIF(c, a, b)` | `CASE WHEN c THEN a ELSE b END` |
//! | `ISNUMERIC(a)` | `CASE WHEN (LENGTH(TRIM(TRANSLATE(a, ' +-.0123456789',' '))) IS NULL) THEN 1 ELSE 0 END` |
//! | `STDEV` / `VAR` / `LEN` / `CEILING` / `COUNT_BIG` | `STDDEV` / `VARIANCE` / `LENGTH` / `CEIL` / `COUNT` |
//! | `LOG(a)` / `LOG(a, b)` / `LOG10(a)` | `LOG(2.718281828459,a)` / `LOG(b,a)` / `LOG(10,a)` |
//! | `RAND()` / `PI()` / `NEWID()` | `DBMS_RANDOM.VALUE` / `3.141592654` / `SYS_GUID()` |
//! | `SQUARE(a)` | `((a)*(a))` |
//! | `HASHBYTES('MD5', a)` | `DBMS_CRYPTO.HASH(a,2)` |
//! | `CHARINDEX(a, b)` | `INSTR(b,a)` |
//! | `LEFT(s, n)` / `RIGHT(s, n)` | `SUBSTR(s,0,n)` / `SUBSTR(s,-n)` |
//! | `CONCAT(a, b, c, …)` | `CONCAT(a, CONCAT(b, CONCAT(c, …)))` |
//! | `CONVERT(VARBINARY, a, 1)` | `TO_NUMBER(a, RPAD('X', LENGTH(a), 'X'))` |
//! | `TRY_CAST(a AS t)` | `CAST(a AS t)` |
//! | `(a & b)` | `BITAND(a, b)` (the parentheses go, [`spelling`]) |
//! | `a + b` (strings) | `a \|\| b` (`concat`) |
//! | `a.dbo.t` | `a.t` |
//!
//! Types keep their written spelling (polyglot's Oracle pass respells most of them, `BOOLEAN`
//! → `NUMBER(1)` among them), except
//! `DATETIME` / `DATETIME2` → `TIMESTAMP`, `BIGINT` → `NUMBER(19)` and `VARCHAR(MAX)` →
//! `VARCHAR2(1024)` (SqlRender's rules). `NVARCHAR(MAX)` and `TEXT` → `VARCHAR2(1024)` too,
//! beyond SqlRender: its row matches `VARCHAR(MAX)` as a whole token, so it leaves those two as
//! written, which Oracle rejects (it has no `(MAX)` length and no `TEXT` type). `VARCHAR2`,
//! not `NVARCHAR2`: `NVARCHAR2(1024)` is 2048 bytes in the default AL16UTF16 national
//! character set, over the 2000-byte limit under `MAX_STRING_SIZE=STANDARD`. As with
//! SqlRender's `VARCHAR(MAX)`, a longer value fails on insert (ORA-12899), but
//! `CAST(x AS VARCHAR2(1024))` silently truncates it. A column's `NOT NULL DEFAULT x` becomes
//! `DEFAULT x NOT NULL` (Oracle wants the default first).
//!
//! **Queries** ([`rewrite`]):
//! - A `SELECT` without `FROM` reads `FROM DUAL`. SqlRender adds it only where its patterns see
//!   the end of the query (`;`, `)`, `UNION`); here every such `SELECT` gets it, since Oracle
//!   before 23ai rejects a `SELECT` without `FROM`. An expression fragment (`CAST(… AS DATE);`)
//!   is not a query and gets none.
//! - `SELECT *, a FROM t` → `SELECT t.*, a FROM t` (the star qualified by the only table's alias
//!   or name; Oracle rejects a bare `*` next to other columns).
//! - `(VALUES (…), …) AS drvd(a, b)` → `(SELECT NULL AS a, NULL AS b FROM DUAL WHERE (0 = 1)
//!   UNION ALL SELECT … FROM DUAL …) values_table` (any alias, which stays unless it is dbplyr's
//!   `drvd`: Oracle before 23ai has no `VALUES` table).
//! - `CREATE INDEX i ON t (a, b) WHERE c` → `CREATE INDEX i ON t (CASE WHEN c THEN a END, CASE
//!   WHEN c THEN b END)` (for any number of columns; SqlRender's pattern has two).
//!
//! **Statements** ([`statements`], target side, last):
//! - `[WITH …] SELECT … INTO t FROM …;` → `CREATE TABLE t AS …` in SqlRender's layout
//!   ([`select_into`]): `AS` on a line of its own before a `WITH`, then `SELECT`, the select
//!   list and `FROM` on lines of their own. Without the `;` there is no SqlRender pattern; the
//!   statement becomes `CREATE TABLE t AS …` on one line (Oracle has no `SELECT … INTO`).
//! - `CREATE TABLE #t …` → a PL/SQL block dropping the emulated table, then the `CREATE TABLE`.
//! - `DROP TABLE IF EXISTS t` (also from `IF OBJECT_ID(…) IS NOT NULL DROP TABLE t`) → a PL/SQL
//!   block that truncates and drops `t`, ignoring ORA-00942. SqlRender's pattern needs the `;`;
//!   here every such statement becomes the block (Oracle before 23ai has no `IF EXISTS`).
//! - `DROP INDEX IF EXISTS i ON t` → a block dropping `i`, ignoring ORA-01418; `DROP INDEX i ON
//!   t` → `DROP INDEX i`.
//! - `CREATE UNIQUE [CLUSTERED] INDEX i ON t (c);` → a block creating it, ignoring ORA-01408.
//! - `IF OBJECT_ID('t', 'U') IS NULL CREATE TABLE t (…)` → a block creating it, ignoring
//!   ORA-00955 ([`conditional`]); for a temp table (`'tempdb..#t'`) the same, on the emulated
//!   name, without the drop (an existing table is kept; SqlRender writes invalid SQL here).
//! - `INSERT INTO t (…) VALUES (…), (…)` → `INSERT ALL INTO t (…) VALUES (…) … SELECT * FROM DUAL`.
//! - `WITH … INSERT INTO t SELECT …` → `INSERT INTO t WITH … SELECT …` (no `unhoist`).
//! - `USE s` → `ALTER SESSION SET current_schema = s`; `UPDATE STATISTICS t` → a comment
//!   (`statements::rewrite`).
//!
//! The text inside `EXECUTE IMMEDIATE '…'` has its quotes doubled (SqlRender copies it as is,
//! which breaks the block for a statement holding a string literal). A block statement ends in
//! `END;` also as the last, unterminated statement: PL/SQL needs it.

use super::build::{
    add, cast, mul, named_type, number, paren, pin_to_target, string, sub, target_func,
};
use super::concat::{concatenation, is_concatenation};
use super::functions::case;
use super::statements::into_as_create_table;
use super::temp_tables::EMULATED_TEMP;
use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use polyglot_sql::expressions::{
    Alias, BinaryOp, Cast, Command, ConstraintType, CreateTable, DataType, DateTimeField, From,
    Function, Identifier, IsNull, Literal, Raw, Select, Star, TableRef, Union,
};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{Dialect, Expression};

const ORACLE: TargetDialect = TargetDialect::Oracle;

/// Table property marking a `CREATE TABLE` made from a terminated `SELECT … INTO` (laid out
/// by [`statements`], which removes it).
pub(super) const FROM_SELECT_INTO: &str = "ohdsi:oracle-select-into";

/// SqlRender's name for dbplyr's derived `VALUES` table, and the name it gets on Oracle.
const DBPLYR_VALUES: &str = "drvd";
const VALUES_TABLE: &str = "values_table";

/// The comment SqlRender writes for `UPDATE STATISTICS`.
pub(super) const NO_STATISTICS: &str =
    "-- ANALYZE should not be used to collect optimizer statistics";

/// The ORA- codes a block ignores: no such table, no such index, the index (or an equal one)
/// exists, the table exists.
const NO_TABLE: i32 = -942;
const NO_INDEX: i32 = -1418;
const INDEX_EXISTS: i32 = -1408;
const TABLE_EXISTS: i32 = -955;

// ---------------------------------------------------------------------------------------------
// Text, before parsing

/// `IF OBJECT_ID('t', 'U') IS NULL CREATE TABLE t (…)`, caught as text before parsing:
/// the `CREATE TABLE` is translated by `translate` and run in a block that ignores ORA-00955
/// (the table exists), as SqlRender writes it. `None`: not this statement, or not Oracle.
///
/// For a temp table (`'tempdb..#t'`) the same block creates the emulated table, so an existing
/// one is kept: the drop a temp table's `CREATE TABLE` otherwise starts with (see the module
/// docs) is left out. SqlRender has no rule for this form: its `CREATE TABLE #t` rule fires
/// first, so its own `IS NULL CREATE TABLE` rule no longer matches and it writes the `IF
/// OBJECT_ID(…) IS NULL` prefix, which Oracle cannot run, in front of a drop and a create.
pub(crate) fn conditional<E>(
    stmt: &str,
    ctx: &TransformCtx,
    translate: impl FnOnce(&str) -> Result<String, E>,
) -> Option<Result<String, E>> {
    if ctx.target != ORACLE {
        return None;
    }
    let (table, body) = if_object_id_is_null(stmt)?;
    let temp = table.contains('#');
    Some(translate(body).map(|created| {
        let create = if temp {
            without_temp_drop(&created)
        } else {
            &created
        };
        block(&[create.to_string()], TABLE_EXISTS, ctx.terminated)
    }))
}

/// The `CREATE TABLE` of a temp table's translation, without the drop block before it
/// ([`statements`] writes `<block>;\n<create>`).
fn without_temp_drop(created: &str) -> &str {
    if !created.starts_with("BEGIN\n  EXECUTE IMMEDIATE 'TRUNCATE TABLE ") {
        return created;
    }
    created
        .split_once("\nEND;\n")
        .map_or(created, |(_, create)| create)
}

/// `IF OBJECT_ID('<t>', 'U') IS NULL CREATE TABLE …` as `<t>` and the `CREATE TABLE …` text.
fn if_object_id_is_null(stmt: &str) -> Option<(String, &str)> {
    use polyglot_sql::tokens::TokenType;
    let tokens = Dialect::get(polyglot_sql::DialectType::TSQL)
        .tokenize(stmt)
        .ok()?;
    let word = |i: usize, w: &str| {
        tokens
            .get(i)
            .is_some_and(|t| t.text.eq_ignore_ascii_case(w))
    };
    let kind = |i: usize, k: TokenType| tokens.get(i).is_some_and(|t| t.token_type == k);
    let shape = word(0, "IF")
        && word(1, "OBJECT_ID")
        && kind(2, TokenType::LParen)
        && kind(3, TokenType::String)
        && kind(4, TokenType::Comma)
        && kind(5, TokenType::String)
        && tokens[5].text.eq_ignore_ascii_case("U")
        && kind(6, TokenType::RParen)
        && word(7, "IS")
        && word(8, "NULL")
        && word(9, "CREATE")
        && word(10, "TABLE");
    if !shape {
        return None;
    }
    // polyglot spans count characters.
    let start = stmt.char_indices().nth(tokens[9].span.start)?.0;
    Some((tokens[3].text.clone(), &stmt[start..]))
}

/// A PL/SQL block running each of `statements` with `EXECUTE IMMEDIATE`, ignoring the error
/// `code`. It ends in `END`: the statement's `;` follows; an unterminated statement gets one
/// here, since PL/SQL needs it.
fn block(statements: &[String], code: i32, terminated: bool) -> String {
    let mut s = String::from("BEGIN\n");
    for stmt in statements {
        s.push_str(&format!(
            "  EXECUTE IMMEDIATE '{}';\n",
            stmt.replace('\'', "''")
        ));
    }
    s.push_str(&format!(
        "EXCEPTION\n  WHEN OTHERS THEN\n    IF SQLCODE != {code} THEN\n      RAISE;\n    END IF;\nEND"
    ));
    if !terminated {
        s.push(';');
    }
    s
}

/// Whether a translated Oracle statement ends in a PL/SQL block's `END` (SqlRender's
/// `splitSql` keeps the `;` after such an `END`, so a single statement keeps it).
pub(crate) fn ends_in_block(sql: &str) -> bool {
    let t = sql.trim_end();
    t.ends_with("\nEND") && t.contains("BEGIN\n")
}

// ---------------------------------------------------------------------------------------------
// Source side

/// Before `statements::rewrite`: `[WITH …] SELECT … INTO t` as `CREATE TABLE t AS …`,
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
            ct.temporary = false;
            if ctx.terminated {
                ct.with_properties
                    .push((FROM_SELECT_INTO.to_string(), String::new()));
            }
            Expression::CreateTable(ct)
        }
        other => other,
    })
}

/// The Oracle function, type and query rules (see the module docs).
pub(crate) fn rewrite(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let e = transform_all(e, &|n| {
        Ok(match n {
            Expression::IfFunc(f) => case(f.condition, f.true_value, f.false_value),
            Expression::Function(f) => function(*f),
            Expression::Year(u) => extract(DateTimeField::Year, u.this),
            Expression::Month(u) => extract(DateTimeField::Month, u.this),
            Expression::Day(u) => extract(DateTimeField::Day, u.this),
            // T-SQL `LOG(n)` is the natural log; polyglot parses it as `Ln`.
            Expression::Ln(l) => call("LOG", vec![raw("2.718281828459"), l.this]),
            Expression::Log(l) => match l.base {
                Some(base) => call("LOG", vec![base, l.this]),
                None => call("LOG", vec![raw("2.718281828459"), l.this]),
            },
            Expression::Rand(_) => raw("DBMS_RANDOM.VALUE"),
            Expression::Pi(_) => raw("3.141592654"),
            Expression::Length(u) => call("LENGTH", vec![u.this]),
            Expression::Ceil(c) => call("CEIL", vec![c.this]),
            Expression::TryCast(c) | Expression::Cast(c) => cast_rule(*c),
            Expression::DataType(mut t) => {
                written(&mut t);
                Expression::DataType(t)
            }
            Expression::CreateTable(mut c) => {
                for col in &mut c.columns {
                    written(&mut col.data_type);
                    default_first(&mut col.constraint_order);
                }
                Expression::CreateTable(c)
            }
            Expression::CreateIndex(mut c) => {
                if let Some(cond) = c.where_clause.take() {
                    let parts = std::mem::take(&mut c.columns);
                    c.key_parts = parts
                        .into_iter()
                        .map(|col| polyglot_sql::expressions::IndexKeyPart {
                            expression: Box::new(case(
                                (*cond).clone(),
                                Expression::Column(Box::new(polyglot_sql::expressions::Column {
                                    name: col.column,
                                    table: None,
                                    join_mark: false,
                                    trailing_comments: Vec::new(),
                                    span: None,
                                    inferred_type: None,
                                })),
                                None,
                            )),
                            prefix_length: None,
                            desc: col.desc,
                            asc: col.asc,
                            nulls_first: None,
                            opclass: None,
                        })
                        .collect();
                }
                Expression::CreateIndex(c)
            }
            Expression::Subquery(s) => values_table(*s),
            Expression::Select(mut s) => {
                qualify_star(&mut s);
                Expression::Select(s)
            }
            other => other,
        })
    })?;
    dual(e, ctx)
}

fn call(name: &str, args: Vec<Expression>) -> Expression {
    target_func(ORACLE, name, args)
}

fn raw(sql: &str) -> Expression {
    Expression::Raw(Raw {
        sql: sql.to_string(),
    })
}

fn extract(field: DateTimeField, e: Expression) -> Expression {
    super::build::extract(field, e)
}

/// The date parts SqlRender's `DATEADD` / `DATEDIFF` patterns name, with T-SQL's
/// abbreviations.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Second,
    Minute,
    Hour,
    Day,
    Month,
    Year,
}

impl Part {
    fn parse(e: &Expression) -> Option<Part> {
        Some(match super::build::date_part_word(e)?.as_str() {
            "second" | "ss" | "s" => Part::Second,
            "minute" | "mi" | "n" => Part::Minute,
            "hour" | "hh" => Part::Hour,
            "day" | "dd" | "d" => Part::Day,
            "month" | "mm" | "m" => Part::Month,
            "year" | "yyyy" | "yy" => Part::Year,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Part::Second => "second",
            Part::Minute => "minute",
            Part::Hour => "hour",
            Part::Day => "day",
            Part::Month => "month",
            Part::Year => "year",
        }
    }

    fn field(self) -> DateTimeField {
        match self {
            Part::Second => DateTimeField::Second,
            Part::Minute => DateTimeField::Minute,
            Part::Hour => DateTimeField::Hour,
            Part::Day => DateTimeField::Day,
            Part::Month => DateTimeField::Month,
            Part::Year => DateTimeField::Year,
        }
    }
}

fn function(mut f: Function) -> Expression {
    let name = f.name.to_ascii_uppercase();
    let a = &f.args;
    match (name.as_str(), a.len()) {
        ("ISNULL", 2) => call("NVL", f.args),
        ("ISNUMERIC", 1) => {
            let translate = call(
                "TRANSLATE",
                vec![a[0].clone(), string(" +-.0123456789"), string(" ")],
            );
            let length = call("LENGTH", vec![call("TRIM", vec![translate])]);
            let is_null = Expression::IsNull(Box::new(IsNull {
                this: length,
                not: false,
                postfix_form: false,
            }));
            case(paren(is_null), number(1), Some(number(0)))
        }
        ("GETDATE", 0) => raw("SYSDATE"),
        ("NEWID", 0) => call("SYS_GUID", vec![]),
        // Renamed in place, so `DISTINCT` stays (polyglot builds new calls without it).
        ("COUNT_BIG" | "STDEV" | "VAR", 1) => {
            f.name = match name.as_str() {
                "STDEV" => "STDDEV",
                "VAR" => "VARIANCE",
                _ => "COUNT",
            }
            .to_string();
            pin_to_target(&mut f, ORACLE);
            Expression::Function(Box::new(f))
        }
        ("SQUARE", 1) => {
            let x = || paren(a[0].clone());
            paren(Expression::Mul(Box::new(BinaryOp::new(x(), x()))))
        }
        ("CHARINDEX", 2) => call("INSTR", vec![a[1].clone(), a[0].clone()]),
        ("LEFT", 2) => call("SUBSTR", vec![a[0].clone(), number(0), a[1].clone()]),
        ("RIGHT", 2) => {
            let neg = Expression::Neg(Box::new(polyglot_sql::expressions::UnaryOp::new(
                a[1].clone(),
            )));
            call("SUBSTR", vec![a[0].clone(), neg])
        }
        ("STDEV", 1) => call("STDDEV", f.args),
        ("VAR", 1) => call("VARIANCE", f.args),
        ("LOG10", 1) => call("LOG", vec![number(10), a[0].clone()]),
        ("HASHBYTES", 2)
            if super::build::string_value(&a[0]).is_some_and(|s| s.eq_ignore_ascii_case("MD5")) =>
        {
            call("DBMS_CRYPTO.HASH", vec![a[1].clone(), number(2)])
        }
        ("EOMONTH", 1) => {
            let day = call(
                "to_char",
                vec![call("last_day", f.args), string("YYYY-MM-DD")],
            );
            call(
                "TO_DATE",
                vec![
                    concatenation(day, string(" 23:59:59")),
                    string("YYYY-MM-DD HH24:MI:SS"),
                ],
            )
        }
        ("CONCAT", n) if n > 2 => {
            let mut args = f.args.into_iter().rev();
            let last = args.next().expect("n > 2");
            let mut acc = last;
            for arg in args {
                acc = call("CONCAT", vec![arg, acc]);
            }
            acc
        }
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
        ("DATEPART" | "DATE_PART", 2) => match Part::parse(&a[0]) {
            Some(p @ (Part::Year | Part::Month | Part::Day)) => extract(p.field(), a[1].clone()),
            _ => Expression::Function(Box::new(f)),
        },
        ("DATEADD", 3) => match Part::parse(&a[0]) {
            Some(p) => date_add(p, a[1].clone(), a[2].clone()),
            None => Expression::Function(Box::new(f)),
        },
        ("DATEDIFF", 3) => match Part::parse(&a[0]) {
            Some(p) => date_diff(p, a[1].clone(), a[2].clone()),
            None => Expression::Function(Box::new(f)),
        },
        ("CONVERT", 3)
            if matches!(&a[0], Expression::DataType(DataType::VarBinary { .. }))
                && is_number(&a[2], "1") =>
        {
            let x = a[1].clone();
            let mask = call(
                "RPAD",
                vec![string("X"), call("LENGTH", vec![x.clone()]), string("X")],
            );
            call("TO_NUMBER", vec![x, mask])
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
            call("TO_DATE", vec![a[1].clone(), string("YYYYMMDD")])
        }
        _ => Expression::Function(Box::new(f)),
    }
}

/// `DATEADD(part, n, d)`.
fn date_add(part: Part, n: Expression, d: Expression) -> Expression {
    match part {
        Part::Month => call("ADD_MONTHS", vec![d, n]),
        Part::Year => call("ADD_MONTHS", vec![d, mul(number(12), n)]),
        _ => paren(add(
            d,
            call("NUMTODSINTERVAL", vec![n, string(part.name())]),
        )),
    }
}

/// `DATEDIFF(part, start, end)`.
///
/// Hour, minute and second are SQL Server's count of the part's boundaries crossed, exactly as
/// SqlRender 1.20.0 writes them (OHDSI/SqlRender PR #414; before it, SqlRender wrote
/// `EXTRACT(HOUR FROM (e - s))`, which on two `TIMESTAMP`s reads one field of the
/// `INTERVAL DAY TO SECOND`, 30 hours apart giving 6, and on two `DATE`s is an error).
/// SqlRender has rules for the full words only and keeps the abbreviations (`hh`, `mi`, `n`,
/// `ss`, `s`) as written; they get the same SQL here. Both
/// ends become `DATE`s (`CAST` to `DATE` drops a `TIMESTAMP`'s fractional seconds), are
/// truncated to the part (`TRUNC(…, 'HH24')`, `TRUNC(…, 'MI')`; a `DATE` already counts
/// whole seconds), and their difference in days is scaled to the part (× 24, × 1440,
/// × 86400) and rounded, since a day fraction such as 1/24 is not exact in `NUMBER`.
fn date_diff(part: Part, start: Expression, end: Expression) -> Expression {
    let as_date = |e: Expression| cast(e, DataType::Date);
    let boundaries = |e: Expression| match part {
        Part::Hour => call("TRUNC", vec![as_date(e), string("HH24")]),
        Part::Minute => call("TRUNC", vec![as_date(e), string("MI")]),
        _ => as_date(e),
    };
    match part {
        Part::Second | Part::Minute | Part::Hour => {
            let per_day = match part {
                Part::Hour => 24,
                Part::Minute => 1440,
                _ => 86_400,
            };
            let days = paren(sub(boundaries(end), boundaries(start)));
            call("ROUND", vec![mul(days, number(per_day))])
        }
        Part::Day => call("CEIL", vec![sub(as_date(end), as_date(start))]),
        Part::Month => call("MONTHS_BETWEEN", vec![as_date(end), as_date(start)]),
        Part::Year => paren(sub(
            extract(DateTimeField::Year, as_date(end)),
            extract(DateTimeField::Year, as_date(start)),
        )),
    }
}

/// `TO_CHAR(a0,'0000')||'<sep>'||TO_CHAR(a1,'00')||…`, one separator per later part.
fn parts(a: &[Expression], seps: &[&str]) -> Expression {
    let to_char = |e: &Expression, fmt: &str| call("TO_CHAR", vec![e.clone(), string(fmt)]);
    let mut text = to_char(&a[0], "0000");
    for (sep, arg) in seps.iter().zip(&a[1..]) {
        text = concatenation(text, string(sep));
        text = concatenation(text, to_char(arg, "00"));
    }
    text
}

/// A cast (a `TRY_CAST` is a plain cast first), by SqlRender's rules: a date string read with
/// `TO_DATE`, a cast to `VARCHAR` without a length as `TO_CHAR`, and the type as written.
fn cast_rule(mut c: Cast) -> Expression {
    if c.to == DataType::Date && is_date_string(&c.this) {
        return call("TO_DATE", vec![c.this, string("YYYYMMDD")]);
    }
    if matches!(c.to, DataType::VarChar { length: None, .. }) {
        return call("TO_CHAR", vec![c.this]);
    }
    written(&mut c.to);
    // Pinned until `spelling::rewrite`: polyglot's Oracle pass respells named types.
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

/// A type as written in the source, with SqlRender's Oracle type rules (see the module docs).
fn written(t: &mut DataType) {
    let name = match &*t {
        // polyglot's Oracle generator writes `NUMBER(1)`; SqlRender keeps `BOOLEAN`.
        DataType::Boolean => "BOOLEAN".to_string(),
        DataType::Int {
            length: None,
            integer_spelling: true,
        } => "INTEGER".to_string(),
        DataType::Int {
            length: None,
            integer_spelling: false,
        } => "INT".to_string(),
        DataType::BigInt { length: None } => "NUMBER(19)".to_string(),
        DataType::SmallInt { length: None } => "SMALLINT".to_string(),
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
        DataType::VarChar {
            length: Some(n), ..
        } => format!("VARCHAR({n})"),
        DataType::Char { length: Some(n) } => format!("CHAR({n})"),
        DataType::Timestamp {
            timezone: false,
            precision: None,
        } => "TIMESTAMP".to_string(),
        ty if super::types::is_varchar_max(ty) => "VARCHAR2(1024)".to_string(),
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

/// Oracle wants a column's `DEFAULT` before its `[NOT] NULL` (`NOT NULL DEFAULT 0` is an
/// error); SqlRender's `NOT NULL DEFAULT @a,` rule swaps them.
fn default_first(order: &mut [ConstraintType]) {
    let null = order
        .iter()
        .position(|c| matches!(c, ConstraintType::NotNull | ConstraintType::Null));
    let default = order
        .iter()
        .position(|c| matches!(c, ConstraintType::Default));
    if let (Some(n), Some(d)) = (null, default) {
        if d > n {
            let item = order[d].clone();
            order[n..=d].rotate_right(1);
            order[n] = item;
        }
    }
}

fn is_number(e: &Expression, n: &str) -> bool {
    matches!(e, Expression::Literal(l) if matches!(l.as_ref(), Literal::Number(v) if v == n))
}

/// `SELECT *, a FROM t` → `SELECT t.*, a FROM t`: a bare `*` next to other columns, with one
/// table (or derived table) and no join.
fn qualify_star(s: &mut Select) {
    let bare = |e: &Expression| matches!(e, Expression::Star(st) if st.table.is_none());
    if s.expressions.len() < 2 || !s.expressions.iter().any(bare) || !s.joins.is_empty() {
        return;
    }
    let Some(from) = &s.from else { return };
    let [only] = from.expressions.as_slice() else {
        return;
    };
    let qualifier = match only {
        Expression::Table(t) => match &t.alias {
            Some(a) => a.clone(),
            None => {
                let parts: Vec<&str> = [&t.catalog, &t.schema]
                    .into_iter()
                    .flatten()
                    .map(|i| i.name.as_str())
                    .chain(std::iter::once(t.name.name.as_str()))
                    .collect();
                if t.name.quoted || t.schema.as_ref().is_some_and(|s| s.quoted) {
                    return;
                }
                Identifier::new(parts.join("."))
            }
        },
        Expression::Subquery(q) => match &q.alias {
            Some(a) => a.clone(),
            None => return,
        },
        _ => return,
    };
    for e in &mut s.expressions {
        if let Expression::Star(st) = e {
            if st.table.is_none() {
                *st = Star {
                    table: Some(qualifier.clone()),
                    ..st.clone()
                };
            }
        }
    }
}

/// `(VALUES (…), …) AS alias(a, b)` → `(SELECT NULL AS a, NULL AS b FROM DUAL WHERE (0 = 1)
/// UNION ALL SELECT … UNION ALL …) alias` (see the module docs). The `FROM DUAL`s are added by
/// [`dual`].
fn values_table(mut s: polyglot_sql::expressions::Subquery) -> Expression {
    let Expression::Values(v) = &s.this else {
        return Expression::Subquery(Box::new(s));
    };
    if s.column_aliases.is_empty() || v.expressions.is_empty() {
        return Expression::Subquery(Box::new(s));
    }
    let mut head = Select::new();
    head.expressions = s
        .column_aliases
        .iter()
        .map(|c| {
            let mut a = Alias::new(Expression::null(), c.clone());
            a.alias_explicit_as = true;
            Expression::Alias(Box::new(a))
        })
        .collect();
    head.where_clause = Some(polyglot_sql::expressions::Where {
        this: paren(Expression::Eq(Box::new(BinaryOp::new(
            number(0),
            number(1),
        )))),
    });
    let mut query = Expression::Select(Box::new(head));
    for row in &v.expressions {
        let mut sel = Select::new();
        sel.expressions = row.expressions.clone();
        query = union_all(query, Expression::Select(Box::new(sel)));
    }
    s.this = query;
    s.column_aliases.clear();
    if s.alias
        .as_ref()
        .is_some_and(|a| !a.quoted && a.name.eq_ignore_ascii_case(DBPLYR_VALUES))
    {
        s.alias = Some(Identifier::new(VALUES_TABLE));
    }
    s.alias_explicit_as = false;
    s.alias_keyword = None;
    Expression::Subquery(Box::new(s))
}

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

/// Every `SELECT` without `FROM` reads `FROM DUAL`, except the one wrapping an expression
/// fragment (see the module docs).
fn dual(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let e = transform_all(e, &|n| match n {
        Expression::Select(mut s) => {
            if s.from.is_none() && !s.expressions.is_empty() {
                s.from = Some(From {
                    expressions: vec![Expression::Table(Box::new(TableRef::new("DUAL")))],
                });
            }
            Ok(Expression::Select(s))
        }
        other => Ok(other),
    })?;
    Ok(match e {
        Expression::Select(mut s) if ctx.fragment => {
            let is_dual = s.from.as_ref().is_some_and(|f| {
                matches!(f.expressions.as_slice(), [Expression::Table(t)] if t.name.name == "DUAL" && t.schema.is_none())
            });
            if is_dual && s.where_clause.is_none() {
                s.from = None;
            }
            Expression::Select(s)
        }
        other => other,
    })
}

// ---------------------------------------------------------------------------------------------
// Target side

/// `(a & b)` → `BITAND(a, b)` without the parentheses SqlRender's pattern consumes; a
/// parameter-led table (`@schema.t`, which polyglot reads as one stage reference) with an alias
/// is written without `AS`, which Oracle rejects before a table alias (polyglot leaves out the
/// `AS` for every other table).
pub(crate) fn spelling(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let writer = crate::ast::polyglot_target(ctx.target, true);
    let d = Dialect::get_by_name(writer).ok_or_else(|| {
        polyglot_sql::Error::Internal(format!("dialect {writer} is not registered"))
    })?;
    transform_all(e, &|n| {
        Ok(match n {
            Expression::Alias(a)
                if a.column_aliases.is_empty()
                    && matches!(&a.this, Expression::StageReference(r)
                        if r.path.is_none() && r.file_format.is_none() && r.pattern.is_none() && !r.quoted) =>
            {
                let table = d.generate(&a.this)?;
                let alias = d.generate(&Expression::Identifier(a.alias.clone()))?;
                raw(&format!("{table} {alias}"))
            }
            Expression::Paren(p) if is_bitand(&p.this) && p.trailing_comments.is_empty() => {
                match p.this {
                    Expression::BitwiseAnd(op) => call("BITAND", vec![op.left, op.right]),
                    other => other,
                }
            }
            Expression::BitwiseAnd(op) => call("BITAND", vec![op.left, op.right]),
            other => other,
        })
    })
}

fn is_bitand(e: &Expression) -> bool {
    matches!(e, Expression::BitwiseAnd(_))
        || matches!(e, Expression::Function(f) if f.name.eq_ignore_ascii_case("BITAND"))
}

/// Last target pass: the statement-level rules (see the module docs). A statement SqlRender
/// writes in a shape polyglot has no node for becomes a `Command` printed from the translated
/// nodes by the write dialect's generator.
pub(crate) fn statements(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let writer = crate::ast::polyglot_target(ctx.target, true);
    let d = Dialect::get_by_name(writer).ok_or_else(|| {
        polyglot_sql::Error::Internal(format!("dialect {writer} is not registered"))
    })?;
    let command = |text: String| Ok(Expression::Command(Box::new(Command { this: text })));
    let table_name = |t: &TableRef| {
        let mut t = t.clone();
        t.alias = None;
        d.generate(&Expression::Table(Box::new(t)))
    };
    match e {
        Expression::CreateTable(mut ct) => {
            let laid_out = take_property(&mut ct, FROM_SELECT_INTO);
            let temp = take_property(&mut ct, EMULATED_TEMP);
            ct.temporary = false;
            let name = table_name(&ct.name)?;
            let create = match ct.as_select.take() {
                Some(query) if laid_out => {
                    let body = super::tsql::select_layout(&query, &d)?;
                    let sep = if has_with(&query) { "\nAS\n" } else { " AS\n" };
                    format!("CREATE TABLE {name}{sep}{body}")
                }
                query => {
                    ct.as_select = query;
                    if !temp {
                        return Ok(Expression::CreateTable(ct));
                    }
                    d.generate(&Expression::CreateTable(ct))?
                }
            };
            if !temp {
                return command(create);
            }
            let drop = block(
                &[
                    format!("TRUNCATE TABLE {name}"),
                    format!("DROP TABLE {name}"),
                ],
                NO_TABLE,
                true,
            );
            command(format!("{drop};\n{create}"))
        }
        Expression::DropTable(dt) if dt.if_exists => {
            let blocks = dt
                .names
                .iter()
                .map(|t| {
                    let name = table_name(t)?;
                    Ok(block(
                        &[
                            format!("TRUNCATE TABLE {name}"),
                            format!("DROP TABLE {name}"),
                        ],
                        NO_TABLE,
                        true,
                    ))
                })
                .collect::<polyglot_sql::Result<Vec<_>>>()?;
            let mut text = blocks.join(";\n");
            if !ctx.terminated {
                text.push(';');
            }
            command(text)
        }
        Expression::DropIndex(di) if di.if_exists => {
            let name = d.generate(&Expression::Table(Box::new(di.name.clone())))?;
            command(block(
                &[format!("DROP INDEX {name}")],
                NO_INDEX,
                ctx.terminated,
            ))
        }
        Expression::CreateIndex(ci) if ci.unique && ctx.terminated => {
            let text = d.generate(&Expression::CreateIndex(ci))?;
            command(block(&[text], INDEX_EXISTS, ctx.terminated))
        }
        Expression::Insert(ins) if ins.values.len() > 1 && ins.query.is_none() => {
            let mut head = (*ins).clone();
            head.values.clear();
            head.with = None;
            let mut rows = Vec::with_capacity(ins.values.len());
            for row in &ins.values {
                let mut one = head.clone();
                one.values = vec![row.clone()];
                let text = d.generate(&Expression::Insert(Box::new(one)))?;
                match text.strip_prefix("INSERT ") {
                    Some(rest) => rows.push(rest.to_string()),
                    None => {
                        return Err(polyglot_sql::Error::Internal(format!(
                            "unexpected INSERT text: {text}"
                        )))
                    }
                }
            }
            command(format!(
                "INSERT ALL\n{}\nSELECT * FROM DUAL",
                rows.join("\n")
            ))
        }
        other => Ok(other),
    }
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

    fn ora(sql: &str) -> String {
        tr(sql, TargetDialect::Oracle)
    }

    /// With a temp emulation schema, as SqlRender's fixtures run.
    fn ora_schema(sql: &str, schema: &str, session: &str) -> String {
        let opts = TranslateOptions {
            temp_emulation_schema: Some(schema.into()),
            session_id: Some(session.into()),
        };
        crate::translate::translate_any_target(sql, TargetDialect::Oracle, &opts).unwrap()
    }

    const DROP_TS_TEMP: &str = "BEGIN\n  EXECUTE IMMEDIATE 'TRUNCATE TABLE ts.h8ki4oq7temp';\n  \
        EXECUTE IMMEDIATE 'DROP TABLE ts.h8ki4oq7temp';\nEXCEPTION\n  WHEN OTHERS THEN\n    \
        IF SQLCODE != -942 THEN\n      RAISE;\n    END IF;\nEND;";

    /// `test-translate-oracle:80`, `:83` and `:84` (temp_emulation_schema `ts`, session
    /// `h8ki4oq7`).
    #[test]
    fn oracle_temp_with_schema() {
        assert_eq!(
            ora_schema("SELECT #tmp.name FROM #tmp;", "ts", "h8ki4oq7"),
            "SELECT h8ki4oq7tmp.name FROM ts.h8ki4oq7tmp;"
        );
        assert_eq!(
            ora_schema("CREATE TABLE #temp (x INT);", "ts", "h8ki4oq7"),
            format!("{DROP_TS_TEMP}\nCREATE TABLE ts.h8ki4oq7temp (x INT);")
        );
        assert_eq!(
            ora_schema("SELECT * INTO #temp FROM my_table;", "ts", "h8ki4oq7"),
            format!("{DROP_TS_TEMP}\nCREATE TABLE ts.h8ki4oq7temp AS\nSELECT\n*\nFROM\nmy_table;")
        );
    }

    #[test]
    fn oracle_temp_without_schema() {
        assert_eq!(
            ora("SELECT #t.a FROM #t JOIN s.p ON #t.a = p.a"),
            "SELECT abcdefght.a FROM abcdefght JOIN s.p ON abcdefght.a = p.a"
        );
        assert_eq!(
            ora("CREATE TABLE #t (a INT)"),
            "BEGIN\n  EXECUTE IMMEDIATE 'TRUNCATE TABLE abcdefght';\n  \
             EXECUTE IMMEDIATE 'DROP TABLE abcdefght';\nEXCEPTION\n  WHEN OTHERS THEN\n    \
             IF SQLCODE != -942 THEN\n      RAISE;\n    END IF;\nEND;\nCREATE TABLE abcdefght (a INT)"
        );
        assert_eq!(ora("SELECT '#x' FROM #t"), "SELECT '#x' FROM abcdefght");
        // An Oracle common user (`c##name`) is not a temp table.
        assert_eq!(ora("SELECT a FROM c##blah.t;"), "SELECT a FROM c##blah.t;");
    }

    /// A 28-character temp name is 36 bytes with the session prefix. SqlRender does not shorten
    /// it: `#` → `%temp_prefix%%session_id%` (`replacementPatterns.csv`) with `%temp_prefix%` =
    /// `<temp emulation schema>.` (`SqlTranslate.translateSqlWithPath`), and a column qualifier
    /// `#t.a` → `%session_id%t.a`; so neither does the translation, in any statement.
    #[test]
    fn oracle_long_temp_name_stable() {
        let name = "cohort_inclusion_stats_temp1";
        assert_eq!(name.len(), 28);
        let sql = format!(
            "CREATE TABLE #{name} (a INT);\nINSERT INTO #{name} (a) SELECT a FROM t;\n\
             SELECT #{name}.a FROM #{name};"
        );
        let out = ora_schema(&sql, "scratch", "abcdefgh");
        // SqlRender's names: the table and the column qualifier.
        let table = "scratch.abcdefghcohort_inclusion_stats_temp1";
        let qualifier = "abcdefghcohort_inclusion_stats_temp1";
        let drop = format!(
            "BEGIN\n  EXECUTE IMMEDIATE 'TRUNCATE TABLE {table}';\n  \
             EXECUTE IMMEDIATE 'DROP TABLE {table}';\nEXCEPTION\n  WHEN OTHERS THEN\n    \
             IF SQLCODE != -942 THEN\n      RAISE;\n    END IF;\nEND;"
        );
        assert_eq!(
            out,
            format!(
                "{drop}\nCREATE TABLE {table} (a INT);\n\
                 INSERT INTO {table} (a) SELECT a FROM t;\n\
                 SELECT {qualifier}.a FROM {table};"
            )
        );
    }

    /// A global temp name (`##t`) is not emulated and keeps its `##` everywhere, as SqlRender's
    /// oracle rows protect it (`##` → `<hash><hash>` → `##`).
    #[test]
    fn oracle_global_temp_keeps_hashes() {
        assert_eq!(
            ora_schema("SELECT ##glob.a FROM ##glob;", "ts", "h8ki4oq7"),
            "SELECT ##glob.a FROM ##glob;"
        );
        assert_eq!(
            ora_schema("CREATE TABLE ##g2 (a INT);", "ts", "h8ki4oq7"),
            "CREATE TABLE ##g2 (a INT);"
        );
        assert_eq!(
            ora_schema(
                "SELECT #t.a, ##g.b FROM #t JOIN ##g ON #t.a = ##g.a;",
                "ts",
                "h8ki4oq7"
            ),
            "SELECT h8ki4oq7t.a, ##g.b FROM ts.h8ki4oq7t JOIN ##g ON h8ki4oq7t.a = ##g.a;"
        );
        assert_eq!(
            ora("SELECT * FROM @schema.##g3;"),
            "SELECT * FROM @schema.##g3;"
        );
        // Parameter-led and aliased: no `AS` (see [`super::spelling`]), and the `##` stays.
        assert_eq!(ora("SELECT * FROM @s.##g x;"), "SELECT * FROM @s.##g x;");
        assert_eq!(ora("SELECT * FROM @s.##g AS x;"), "SELECT * FROM @s.##g x;");
        assert_eq!(
            ora("SELECT x.a, y.b FROM @s.##g x JOIN @s.##h AS y ON x.a = y.a;"),
            "SELECT x.a, y.b FROM @s.##g x JOIN @s.##h y ON x.a = y.a;"
        );
        assert_eq!(
            ora_schema(
                "SELECT * FROM @s.#t x JOIN @s.##g y ON x.a = y.a;",
                "ts",
                "h8ki4oq7"
            ),
            "SELECT * FROM @s.h8ki4oq7t x JOIN @s.##g y ON x.a = y.a;"
        );
    }

    /// The text backstop restores a marker that reached the output, on emulating targets only.
    #[test]
    fn global_marker_backstop() {
        use crate::ast::transforms::temp_tables::{unhide_global, GLOBAL_MARK};
        let mut ctx = crate::ast::TransformCtx {
            session_id: "abcdefgh".into(),
            temp_prefix: String::new(),
            target: TargetDialect::Oracle,
            statement: String::new(),
            hints: Vec::new(),
            terminated: false,
            fragment: false,
        };
        let leaked = format!("SELECT * FROM @s.{GLOBAL_MARK}g x");
        assert_eq!(
            unhide_global(leaked.clone(), &ctx),
            "SELECT * FROM @s.##g x"
        );
        ctx.target = TargetDialect::DuckDb;
        assert_eq!(unhide_global(leaked.clone(), &ctx), leaked);
    }

    // Rules beyond SqlRender (see the module docs): each one keeps the output valid on Oracle.

    /// Quotes inside the text of an `EXECUTE IMMEDIATE` are doubled (SqlRender copies them as
    /// they are, which ends the string early).
    #[test]
    fn oracle_block_doubles_quotes() {
        assert_eq!(
            ora("IF OBJECT_ID('t', 'U') IS NULL CREATE TABLE t (a VARCHAR(10) DEFAULT 'x');"),
            "BEGIN\n  EXECUTE IMMEDIATE 'CREATE TABLE t (a VARCHAR(10) DEFAULT ''x'')';\n\
             EXCEPTION\n  WHEN OTHERS THEN\n    IF SQLCODE != -955 THEN\n      RAISE;\n    \
             END IF;\nEND;"
        );
        assert_eq!(
            ora("CREATE UNIQUE INDEX i ON t (a) WHERE b = 'y';"),
            "BEGIN\n  EXECUTE IMMEDIATE 'CREATE UNIQUE INDEX i ON t(CASE WHEN b = ''y'' THEN a END)';\n\
             EXCEPTION\n  WHEN OTHERS THEN\n    IF SQLCODE != -1408 THEN\n      RAISE;\n    \
             END IF;\nEND;"
        );
    }

    /// `IF OBJECT_ID('tempdb..#t', 'U') IS NULL CREATE TABLE #t` creates the emulated table
    /// only if it is absent: no drop.
    #[test]
    fn oracle_temp_create_if_absent_keeps_the_table() {
        let out = ora("IF OBJECT_ID('tempdb..#t', 'U') IS NULL CREATE TABLE #t (x INT);");
        assert!(!out.contains("DROP"), "{out}");
        assert!(!out.contains("TRUNCATE"), "{out}");
        assert!(
            out.starts_with("BEGIN\n  EXECUTE IMMEDIATE 'CREATE TABLE "),
            "{out}"
        );
        assert!(out.contains("t (x INT)';\nEXCEPTION"), "{out}");
        assert!(out.contains("IF SQLCODE != -955 THEN"), "{out}");
        assert!(out.ends_with("END;"), "{out}");
        assert!(!out.contains('#'), "{out}");
    }

    /// `CREATE INDEX … WHERE` for any number of columns (SqlRender's pattern has exactly two).
    #[test]
    fn oracle_index_where_any_column_count() {
        assert_eq!(
            ora("CREATE INDEX i ON t (a) WHERE c > 0;"),
            "CREATE INDEX i ON t(CASE WHEN c > 0 THEN a END);"
        );
        assert_eq!(
            ora("CREATE INDEX i ON t (a, b, c) WHERE c > 0;"),
            "CREATE INDEX i ON t(CASE WHEN c > 0 THEN a END, CASE WHEN c > 0 THEN b END, \
             CASE WHEN c > 0 THEN c END);"
        );
    }

    /// A `VALUES` table with any alias (SqlRender's pattern needs dbplyr's `drvd`).
    #[test]
    fn oracle_values_any_alias() {
        assert_eq!(
            ora("SELECT x, y FROM (VALUES (1, 'a'), (2, 'b')) AS v(x, y);"),
            "SELECT x, y FROM (SELECT NULL AS x, NULL AS y FROM DUAL WHERE (0 = 1) UNION ALL \
             SELECT 1, 'a' FROM DUAL UNION ALL SELECT 2, 'b' FROM DUAL) v;"
        );
    }

    /// No `AS` before the alias of a parameter-led table name (Oracle rejects `AS` there).
    #[test]
    fn oracle_stage_alias_without_as() {
        assert_eq!(
            ora("SELECT * FROM @schema.t AS x WHERE x.a = 1;"),
            "SELECT * FROM @schema.t x WHERE x.a = 1;"
        );
    }

    /// `DROP TABLE IF EXISTS`, `SELECT … INTO` and `CREATE TABLE #t` without the `;` that
    /// SqlRender's patterns need (Oracle before 23ai has no `IF EXISTS`, and no `SELECT … INTO`
    /// that makes a table).
    #[test]
    fn oracle_unterminated_statements() {
        let drop = |t: &str| {
            format!(
                "BEGIN\n  EXECUTE IMMEDIATE 'TRUNCATE TABLE {t}';\n  \
                 EXECUTE IMMEDIATE 'DROP TABLE {t}';\nEXCEPTION\n  WHEN OTHERS THEN\n    \
                 IF SQLCODE != -942 THEN\n      RAISE;\n    END IF;\nEND;"
            )
        };
        assert_eq!(ora("DROP TABLE IF EXISTS t"), drop("t"));
        assert_eq!(
            ora("SELECT a INTO t FROM s"),
            "CREATE TABLE t AS SELECT a FROM s"
        );
        assert_eq!(
            ora("SELECT a INTO #t FROM s"),
            format!(
                "{}\nCREATE TABLE abcdefght AS SELECT a FROM s",
                drop("abcdefght")
            )
        );
        assert_eq!(
            ora("CREATE TABLE #t (a INT)"),
            format!("{}\nCREATE TABLE abcdefght (a INT)", drop("abcdefght"))
        );
    }

    /// `FROM DUAL` on every `SELECT` without `FROM`, also unterminated and nested ones
    /// (SqlRender adds it only before `;`, `)` or `UNION`).
    #[test]
    fn oracle_from_dual_everywhere() {
        assert_eq!(ora("SELECT 1"), "SELECT 1 FROM DUAL");
        assert_eq!(
            ora("SELECT 1 UNION ALL SELECT 2"),
            "SELECT 1 FROM DUAL UNION ALL SELECT 2 FROM DUAL"
        );
        assert_eq!(
            ora("SELECT a FROM t WHERE a IN (SELECT 1)"),
            "SELECT a FROM t WHERE a IN (SELECT 1 FROM DUAL)"
        );
        assert_eq!(
            ora("SELECT (SELECT MAX(a)) AS m"),
            "SELECT (SELECT MAX(a) FROM DUAL) m FROM DUAL"
        );
    }

    /// SqlRender passes a long ordinary name through (its `check` only warns, at 63
    /// characters); so does the translation.
    #[test]
    fn oracle_identifier_over_30_bytes() {
        let long = "a_table_name_well_over_thirty_bytes";
        assert!(long.len() > 30);
        assert_eq!(
            ora(&format!("SELECT {long}.a FROM {long};")),
            format!("SELECT {long}.a FROM {long};")
        );
        assert_eq!(
            ora(&format!("CREATE TABLE {long} (a INT);")),
            format!("CREATE TABLE {long} (a INT);")
        );
    }
}
