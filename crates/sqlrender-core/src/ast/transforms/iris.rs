//! InterSystems IRIS. SqlRender writes IRIS SQL by text replacement with its iris rows of
//! `replacementPatterns.csv` (rows 1459–1572). They keep most T-SQL as written (`TOP`,
//! `ISNULL`, `LEN`, `DATEADD`, `DATEDIFF`, `GETDATE`, the types), which IRIS reads, so IRIS is
//! written through polyglot's generic SQL (`ohdsi-iris`, chosen by probe), with every call and
//! type SqlRender has no row for pinned as written.
//!
//! **Temp tables** are emulated (`TempStrategy::Emulated`, see `temp_tables`): SqlRender's `#`
//! → `%temp_prefix%%session_id%` row writes `<schema>.<session id>` for every `#`, also in a
//! column qualifier and twice in a global name (`TempPrefix::EveryHash`). They are made by
//! `CREATE GLOBAL TEMPORARY TABLE` (IRIS keeps the definition, each process sees its own
//! rows):
//! - `CREATE TABLE #t (…)` → `DROP TABLE IF EXISTS t;\nCREATE GLOBAL TEMPORARY TABLE t (…)`;
//! - `[WITH …] SELECT … INTO #t FROM …` and `WITH … SELECT … INTO #t` →
//!   `CREATE GLOBAL TEMPORARY TABLE t AS [WITH …] SELECT …`, without a drop;
//! - `SELECT … INTO #t` without `FROM` or `WITH`, and `CREATE TABLE #t AS SELECT …`, make an
//!   ordinary table, as SqlRender's rows do (its `SELECT @a INTO @b;` row precedes its `SELECT
//!   @a INTO #@b;` row, and its `CREATE TABLE #@table (…)` row needs a column list).
//!
//! **Functions and types** ([`rewrite`], source side), as SqlRender writes them:
//!
//! | T-SQL | IRIS |
//! |---|---|
//! | `TRY_CAST(a AS t)` | `CAST(a AS t)` |
//! | `IIF(c, a, b)` | `CASE WHEN c THEN a ELSE b END` |
//! | `CAST('x' AS DATE)`, `CAST(CONCAT(…) AS DATE)`, `CONVERT(DATE, a)` | `TO_DATE(…, 'YYYYMMDD')` |
//! | `DATEADD(d \| dd \| day \| m \| mm \| yy \| yyyy, n, d)` before `AS` (an alias or a cast's type) | `TO_DATE(DATEADD(…),'YYYY-MM-DD HH:MI:SS')` |
//! | `COALESCE(a, DATEADD(day, n, d))`, `COALESCE(a, DATEADD(day, …), DATEADD(day, …))` | each `DATEADD` as `CAST(… AS DATE)` |
//! | `CASE WHEN DATEADD(day,a,b) > op_end_date THEN op_end_date ELSE DATEADD(day,a,b) END AS end_date` | each `DATEADD` as `CAST(… AS DATE)` |
//! | `SELECT x AS cohort_definition_id` (or `design_hash`) `, person_id, start_date, end_date` | `start_date`, `end_date` as `CAST(… AS DATE)` |
//! | `SELECT cohort_definition_id, subject_id, cohort_start_date, cohort_end_date, a AS adjusted_start_date, b AS adjusted_end_date` | `a`, `b` as `CAST(… AS DATE)` |
//! | `COUNT_BIG` / `STDEV` / `STDEV_POP` / `STDEV_SAMP` / `EOMONTH` | `COUNT` / `STDDEV` / `STDDEV_POP` / `STDDEV_SAMP` / `LAST_DAY` (`DISTINCT` kept) |
//! | `NEWID()`, `RAND()` | `$TSQL_NEWID()` |
//! | `CONCAT(a, b, …)` (two or more) | `a \|\| b \|\| …` |
//! | `DATEFROMPARTS(y, m, d)` | `TO_DATE(TO_CHAR(y,'FM0000')\|\|'-'\|\|TO_CHAR(m,'FM00')\|\|'-'\|\|TO_CHAR(d,'FM00'), 'YYYY-MM-DD')` |
//! | `DATETIMEFROMPARTS(y, m, d, h, mi, s, ms)` | the same with the time, `'YYYY-MM-DD HH24:MI:SS.FF'` |
//! | `x.domain`, `@schema.domain` | `x."DOMAIN"`, `@schema."DOMAIN"` (`DOMAIN` is reserved in IRIS) |
//! | `… AS min`, `… AS max`, `… AS count` | `… AS "MIN"`, `"MAX"`, `"COUNT"` |
//! | `FROM (VALUES (1, 2), …) AS drvd(a, b)` | `FROM ((SELECT NULL AS a, NULL AS b WHERE (0 = 1)) UNION ALL (SELECT 1, 2) UNION ALL …) AS values_table` |
//!
//! Every other call (`ISNULL`, `LEN`, `GETDATE`, `CHARINDEX`, `CONVERT(INT, a)`, `RAND(n)`,
//! …) and type stays as written: SqlRender has no iris row for it. A `+` next to a string is
//! `||` (`concat`, SqlRender's `+ '@a'`, `'@a' +` and `CAST(@a AS varchar) +` rows); `DATEADD`,
//! `DATEDIFF`, `DATEPART` and a `CONVERT` with a style stay as written (`date_guard`: IRIS has
//! T-SQL's date functions).
//!
//! **`%EXACT`** ([`spelling`], target side). IRIS compares strings case-insensitively in
//! `GROUP BY` and `SELECT DISTINCT` and returns them upper-cased; SqlRender's rows wrap each
//! `GROUP BY` item, and each `SELECT DISTINCT` item, in IRIS's `%EXACT`, which keeps T-SQL's
//! meaning: `GROUP BY %EXACT(a), %EXACT(b)`; `SELECT DISTINCT %EXACT(a) AS a, %EXACT(t.b) AS b,
//! %EXACT(x) AS y, %EXACT(f(c))`, with `*`, `t.*` and `NULL` as written.
//!
//! **Statements** ([`statements`], target side, last), as SqlRender writes them:
//! `CREATE TABLE t AS (SELECT … ORDER BY …)` and `CREATE TABLE t AS (SELECT …) ORDER BY …`
//! without the parentheses (the second before parsing, [`ctas_parentheses`]); `CREATE
//! CLUSTERED INDEX` → `CREATE INDEX`; `CREATE INDEX … WHERE …` without the `WHERE`; `DROP
//! INDEX i ON t` with its table; `UPDATE STATISTICS t` → `TUNE TABLE t`; `TRUNCATE TABLE t` →
//! `DELETE FROM t`; `IF OBJECT_ID(…) IS NULL CREATE TABLE` / `IS NOT NULL DROP TABLE` →
//! `CREATE TABLE IF NOT EXISTS` / `DROP TABLE IF EXISTS`; `ALTER TABLE t ADD a INT, b INT` and
//! `ALTER TABLE t ALTER COLUMN a INT` as written (IRIS rejects polyglot's `ADD COLUMN …, ADD
//! COLUMN …` and `SET DATA TYPE`, checked in the IRIS container).
//!
//! **Beyond SqlRender**, each where SqlRender's text is rejected by IRIS (checked in the IRIS
//! container) or would lose what the T-SQL means (pinned by the tests below):
//! - SqlRender's statement rows end in `;`, so it leaves an unterminated `SELECT … INTO`,
//!   `TRUNCATE`, `UPDATE STATISTICS`, `CREATE CLUSTERED INDEX` or `GROUP BY` as written: here
//!   they get the same translation as terminated ones (IRIS rejects `SELECT … INTO t`).
//! - `SELECT DISTINCT` items SqlRender's rows write as invalid SQL: a literal (`%EXACT('x')
//!   AS 'x'`), an alias without `AS` (`%EXACT(a b) AS a b`), `TOP n` without parentheses
//!   (`%EXACT(TOP 10 a) AS TOP 10 a`), `a % 2` (`AS a % 2`) and a parameter (`AS @p`) are
//!   `%EXACT('x')`, `%EXACT(a) AS b`, `TOP 10 %EXACT(a) AS a`, `%EXACT(a % 2)`, `%EXACT(@p)`.
//! - `GROUP BY` items only, not what follows them: SqlRender wraps `GROUP BY a EXCEPT SELECT
//!   …` as `%EXACT(a EXCEPT SELECT …)` and `GROUP BY ROLLUP(a)` as `%EXACT(ROLLUP(a))`. A
//!   `ROLLUP`, `CUBE` or `GROUPING SETS` stays as written (IRIS has none, so it fails loudly).
//! - `IF OBJECT_ID('tempdb..#t', 'U') IS NULL CREATE TABLE #t (…)` → `CREATE GLOBAL TEMPORARY
//!   TABLE IF NOT EXISTS t (…)` (SqlRender writes `IF OBJECT_ID(…) IS NULL DROP TABLE IF EXISTS
//!   t; CREATE GLOBAL TEMPORARY TABLE t (…)`).
//! - A `drvd.a` qualifier of SqlRender's `values_table` is `values_table.a` (SqlRender keeps
//!   `drvd.a`, which names no table any more); a `JOIN (VALUES …) AS drvd(…)` too.
//! - T-SQL's `[name]` is `"name"` (IRIS rejects `[`).
//! - `CONVERT(DATE, a, 112)` stays as written (`date_guard`), which IRIS reads; SqlRender's
//!   `TO_DATE(a, 112, 'YYYYMMDD')` is rejected by IRIS.
//! - `INSERT … VALUES (…), (…)` → `INSERT … SELECT … UNION ALL SELECT …`: IRIS rejects a
//!   `VALUES` list of more than one row, which SqlRender keeps. Built as a balanced tree
//!   (`set_ops::union_all`), so any number of rows translates; IRIS 2026.1 itself crashes the
//!   process (signal 11) compiling a `UNION ALL` of about 2000 branches, so a longer `INSERT`
//!   must be split by the caller (`exec_iris::many_values_rows` runs 1500).
//! - A table hint (`WITH (NOLOCK)`) is dropped, as on every target; IRIS rejects the hint
//!   SqlRender keeps.
//!
//! `TOP n` is printed as written ([`spelling`]): polyglot's generic writer would write `LIMIT n`.

use super::build::{cast, named_type, number, paren, pin_to_target, string, target_func, VERBATIM};
use super::concat::concatenation;
use super::functions::case;
use super::impala::{respelled, types_as_written};
use super::netezza::alter_table;
use super::shared::{command, has_with, table_name, take_with_property, writer};
use super::statements::{into_as_create_table, leftmost_select};
use super::temp_tables::{is_temp, EMULATED_TEMP};
use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use crate::tokenize::tokenize_sql;
use polyglot_sql::expressions::{
    Alias, AlterColumnAction, AlterTableAction, BinaryOp, CreateTable, DataType, Function,
    Identifier, Literal, Raw, Select, Union, Where,
};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{Dialect, Expression};

const IRIS: TargetDialect = TargetDialect::Iris;

/// The table modifier of an IRIS temp table.
const GLOBAL_TEMPORARY: &str = "GLOBAL TEMPORARY";

/// IRIS's exact-collation function (see the module docs).
const EXACT: &str = "%EXACT";

/// The alias SqlRender's VALUES rows read and the one they write.
const DBPLYR_VALUES: &str = "drvd";
const VALUES_TABLE: &str = "values_table";

// ---------------------------------------------------------------------------------------------
// Text, before parsing

/// SqlRender's `CREATE TABLE @a AS (@b) ORDER BY @c;` row, which polyglot cannot parse: the
/// parentheses around the query go when an `ORDER BY` follows them. `None`: no such statement.
pub(crate) fn ctas_parentheses(stmt: &str, ctx: &TransformCtx) -> Option<String> {
    if ctx.target != IRIS {
        return None;
    }
    let tokens: Vec<_> = tokenize_sql(stmt)
        .into_iter()
        .filter(|t| !t.in_quotes)
        .collect();
    let word = |i: usize, w: &str| {
        tokens
            .get(i)
            .is_some_and(|t| t.text.eq_ignore_ascii_case(w))
    };
    if !word(0, "CREATE") || !word(1, "TABLE") {
        return None;
    }
    // The first `AS` after the name, then `(`.
    let as_at = (2..tokens.len()).find(|&i| word(i, "AS") || tokens[i].text == "(")?;
    if !word(as_at, "AS") || tokens.get(as_at + 1)?.text != "(" {
        return None;
    }
    let open = as_at + 1;
    let mut depth = 0usize;
    let mut close = None;
    for (i, t) in tokens.iter().enumerate().skip(open) {
        match t.text.as_str() {
            "(" => depth += 1,
            ")" => {
                depth -= 1;
                if depth == 0 {
                    close = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let close = close?;
    if !word(close + 1, "ORDER") {
        return None;
    }
    let (o, c) = (tokens[open].start, tokens[close].start);
    Some(format!(
        "{} {} {}",
        &stmt[..o],
        &stmt[o + 1..c],
        &stmt[c + 1..]
    ))
}

// ---------------------------------------------------------------------------------------------
// Source side

/// Before `statements::rewrite` (while a temp name still has its `#`): `[WITH …] SELECT … INTO
/// t` as `CREATE TABLE t AS [WITH …] SELECT …`, and `WITH … CREATE TABLE t AS SELECT …` with
/// its CTEs on the query, as SqlRender's rows write them; a temp table made so is `GLOBAL
/// TEMPORARY` (see the module docs).
pub(crate) fn select_into(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    Ok(match e {
        e @ (Expression::Select(_)
        | Expression::Union(_)
        | Expression::Intersect(_)
        | Expression::Except(_)) => match into_as_create_table(e) {
            Expression::CreateTable(mut ct) => {
                let query = ct.as_select.as_mut();
                let with = query.as_ref().is_some_and(|q| has_with(q));
                let from = query
                    .and_then(leftmost_select)
                    .is_some_and(|s| s.from.is_some());
                // SqlRender's `SELECT @a INTO @b;` precedes its `SELECT @a INTO #@b;`.
                let plain = ctx.terminated && !from && !with;
                if is_temp(&ct.name.name) && !plain {
                    ct.table_modifier = Some(GLOBAL_TEMPORARY.to_string());
                }
                Expression::CreateTable(ct)
            }
            other => other,
        },
        // SqlRender's `WITH @cte CREATE TABLE [#]@table AS @select;` rows.
        Expression::CreateTable(mut ct) if ct.with_cte.is_some() && ct.as_select.is_some() => {
            let with = ct.with_cte.take();
            if let Some(q) = ct.as_select.as_mut() {
                set_with(q, with);
            }
            if is_temp(&ct.name.name) {
                ct.table_modifier = Some(GLOBAL_TEMPORARY.to_string());
            }
            Expression::CreateTable(ct)
        }
        other => other,
    })
}

/// `with` on query `q` (`WITH … SELECT …`), merged before any CTEs `q` has of its own.
fn set_with(q: &mut Expression, with: Option<polyglot_sql::expressions::With>) {
    let Some(mut with) = with else { return };
    let slot = match q {
        Expression::Select(s) => &mut s.with,
        Expression::Union(u) => &mut u.with,
        Expression::Intersect(i) => &mut i.with,
        Expression::Except(x) => &mut x.with,
        _ => return,
    };
    if let Some(own) = slot.take() {
        with.ctes.extend(own.ctes);
        with.recursive |= own.recursive;
    }
    *slot = Some(with);
}

/// The iris function, cast, name and type rules (see the module docs), in SqlRender's row
/// order where it matters: its `TRY_CAST` row before its `CAST(… AS DATE)` rows, those before
/// its `CONCAT` rows, and its `DATEADD … AS` rows before its `COALESCE` rows.
pub(crate) fn rewrite(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let e = transform_all(e, &|n| {
        Ok(match n {
            Expression::TryCast(c) => Expression::Cast(c),
            other => other,
        })
    })?;
    // The cast rows, and the `DATEADD … AS` rows (an `AS` after the call: an alias or a cast's
    // type), on the casts and aliases as written.
    let e = transform_all(e, &|n| {
        Ok(match n {
            Expression::Cast(c) if c.to == DataType::Date && is_date_text(&c.this) => {
                call("TO_DATE", vec![c.this, string("YYYYMMDD")])
            }
            Expression::Cast(mut c) if dateadd_part(&c.this).is_some_and(dateadd_as) => {
                c.this = dateadd_as_date(c.this);
                Expression::Cast(c)
            }
            Expression::Alias(mut a)
                if a.alias_explicit_as && dateadd_part(&a.this).is_some_and(dateadd_as) =>
            {
                a.this = dateadd_as_date(a.this);
                Expression::Alias(a)
            }
            other => other,
        })
    })?;
    let e = transform_all(e, &|n| {
        Ok(match n {
            Expression::IfFunc(f) => case(f.condition, f.true_value, f.false_value),
            Expression::Function(f) => function(*f),
            Expression::Rand(r) => match r.seed {
                None => call("$TSQL_NEWID", vec![]),
                // No iris row: as written.
                Some(seed) => call("RAND", vec![*seed]),
            },
            // No iris row: as written (polyglot writes `LENGTH`, and `LOG(b, a)`).
            Expression::Length(u) => call("LEN", vec![u.this]),
            Expression::Ln(l) => call("LOG", vec![l.this]),
            Expression::Log(l) => match l.base {
                Some(base) => call("LOG", vec![l.this, base]),
                None => call("LOG", vec![l.this]),
            },
            // As written: polyglot's T-SQL pass would turn a 2-argument `COALESCE` into `ISNULL`.
            Expression::Coalesce(mut f) => {
                let original = f.original_name.take().unwrap_or_else(|| "COALESCE".into());
                if original.eq_ignore_ascii_case("COALESCE") {
                    coalesce_dates(&mut f.expressions);
                }
                call(&original, f.expressions)
            }
            Expression::Alias(mut a) => {
                if a.alias_explicit_as && a.alias.name.eq_ignore_ascii_case("end_date") {
                    end_date_case(&mut a.this);
                }
                quote_aggregate_name(&mut a.alias, true);
                Expression::Alias(a)
            }
            // Beyond SqlRender: IRIS rejects a `VALUES` list of more than one row.
            Expression::Insert(mut i) if i.values.len() > 1 && i.query.is_none() => {
                let rows = i.values.drain(..).map(|row| {
                    let mut one = Select::new();
                    one.expressions = row;
                    Expression::Select(Box::new(one))
                });
                // Balanced: polyglot's depth limit would stop a left-deep chain of 4096 rows.
                i.query = Some(super::set_ops::union_all(rows.collect()));
                Expression::Insert(i)
            }
            Expression::Select(mut s) => {
                cohort_dates(&mut s.expressions);
                Expression::Select(Box::new(values_table(*s)))
            }
            Expression::Table(mut t) => {
                if t.schema.is_some() {
                    quote_domain(&mut t.name);
                }
                if let Some(alias) = t.alias.as_mut() {
                    quote_aggregate_name(alias, t.alias_explicit_as);
                }
                Expression::Table(t)
            }
            Expression::Subquery(mut s) => {
                if let Some(alias) = s.alias.as_mut() {
                    quote_aggregate_name(alias, s.alias_explicit_as);
                }
                Expression::Subquery(s)
            }
            Expression::Column(mut c) => {
                if c.table.is_some() {
                    quote_domain(&mut c.name);
                }
                Expression::Column(c)
            }
            Expression::Dot(mut d) => {
                quote_domain(&mut d.field);
                Expression::Dot(d)
            }
            Expression::StageReference(mut r) => {
                if let Some(dot) = r.name.rfind('.') {
                    if r.name[dot + 1..].eq_ignore_ascii_case("domain") {
                        r.name.replace_range(dot + 1.., "\"DOMAIN\"");
                    }
                }
                Expression::StageReference(r)
            }
            other => other,
        })
    })?;
    // Every type as written (SqlRender has no iris type row), on the types the call rows read
    // as written (`CONVERT(DATE, …)`).
    transform_all(e, &|n| {
        Ok(match n {
            Expression::DataType(mut t) => {
                as_written(&mut t);
                Expression::DataType(t)
            }
            Expression::Cast(mut c) => {
                as_written(&mut c.to);
                c.inferred_type = Some(c.to.clone());
                Expression::Cast(c)
            }
            Expression::CreateTable(mut c) => {
                c.columns
                    .iter_mut()
                    .for_each(|col| as_written(&mut col.data_type));
                Expression::CreateTable(c)
            }
            Expression::AlterTable(mut a) => {
                for action in &mut a.actions {
                    match action {
                        AlterTableAction::AddColumn { column, .. } => {
                            as_written(&mut column.data_type)
                        }
                        AlterTableAction::AlterColumn {
                            action: AlterColumnAction::SetDataType { data_type, .. },
                            ..
                        } => as_written(data_type),
                        _ => {}
                    }
                }
                Expression::AlterTable(a)
            }
            other => other,
        })
    })
}

fn call(name: &str, args: Vec<Expression>) -> Expression {
    target_func(IRIS, name, args)
}

/// `f` renamed to `name` and written as is for IRIS, keeping its other fields (`DISTINCT`).
fn renamed(mut f: Function, name: &str) -> Expression {
    f.name = name.to_string();
    pin_to_target(&mut f, IRIS);
    Expression::Function(Box::new(f))
}

fn function(f: Function) -> Expression {
    let name = f.name.to_ascii_uppercase();
    let a = &f.args;
    match (name.as_str(), a.len()) {
        ("CONVERT", 2) if matches!(&a[0], Expression::DataType(DataType::Date)) => {
            call("TO_DATE", vec![a[1].clone(), string("YYYYMMDD")])
        }
        ("COUNT_BIG", 1) => renamed(f, "COUNT"),
        ("STDEV", 1) => renamed(f, "STDDEV"),
        ("STDEV_POP", 1) => renamed(f, "STDDEV_POP"),
        ("STDEV_SAMP", 1) => renamed(f, "STDDEV_SAMP"),
        ("EOMONTH", 1) => renamed(f, "LAST_DAY"),
        ("NEWID", 0) => call("$TSQL_NEWID", vec![]),
        ("CONCAT", n) if n >= 2 => {
            let mut args = f.args.into_iter();
            let first = args.next().unwrap_or_else(|| unreachable!("two or more"));
            args.fold(first, concatenation)
        }
        ("DATEFROMPARTS", 3) => from_parts("TO_DATE", a, "YYYY-MM-DD"),
        ("DATETIMEFROMPARTS", 7) => from_parts("TO_TIMESTAMP", a, "YYYY-MM-DD HH24:MI:SS.FF"),
        // A call without an iris row stays as written: polyglot's generic SQL would respell
        // it (`GETDATE` → `CURRENT_TIMESTAMP`, `REPLICATE` → `REPEAT`, …).
        _ => {
            let mut f = f;
            if f.source_dialect.is_none() {
                pin_to_target(&mut f, IRIS);
            }
            Expression::Function(Box::new(f))
        }
    }
}

/// `to(TO_CHAR(a0,'FM0000')||'-'||TO_CHAR(a1,'FM00')||…, '<format>')`, SqlRender's
/// `DATEFROMPARTS` / `DATETIMEFROMPARTS` rows (the milliseconds `'FM000'`).
fn from_parts(to: &str, args: &[Expression], format: &str) -> Expression {
    const SEPARATORS: [&str; 6] = ["-", "-", " ", ":", ":", "."];
    let to_char = |e: &Expression, fmt: &str| call("TO_CHAR", vec![e.clone(), string(fmt)]);
    let mut text = to_char(&args[0], "FM0000");
    for (i, arg) in args.iter().enumerate().skip(1) {
        let fmt = if i == 6 { "FM000" } else { "FM00" };
        text = concatenation(text, string(SEPARATORS[i - 1]));
        text = concatenation(text, to_char(arg, fmt));
    }
    call(to, vec![text, string(format)])
}

/// Whether `CAST(x AS DATE)` is one of SqlRender's `CAST('@a' AS DATE)` or `CAST(CONCAT(@a) AS
/// DATE)` rows. Its `CAST('@a' + @b AS DATE)` rows never apply: its `+ '@a'` rows, which run
/// first, have made the `+` a `||`.
fn is_date_text(x: &Expression) -> bool {
    match x {
        Expression::Literal(l) => matches!(l.as_ref(), Literal::String(_)),
        Expression::Function(f) => f.name.eq_ignore_ascii_case("CONCAT"),
        _ => false,
    }
}

/// The date part of a `DATEADD` call kept as written (`date_guard`), lower case.
fn dateadd_part(e: &Expression) -> Option<String> {
    let Expression::Function(f) = e else {
        return None;
    };
    let name = f.name.strip_prefix(VERBATIM)?;
    if !name.eq_ignore_ascii_case("DATEADD") || f.args.len() != 3 {
        return None;
    }
    match &f.args[0] {
        Expression::Var(v) => Some(v.this.to_ascii_lowercase()),
        _ => None,
    }
}

/// The date parts of SqlRender's ` DATEADD(@part, @a, @b) AS` rows.
fn dateadd_as(part: String) -> bool {
    matches!(
        part.as_str(),
        "d" | "dd" | "day" | "m" | "mm" | "yy" | "yyyy"
    )
}

fn dateadd_as_date(e: Expression) -> Expression {
    call("TO_DATE", vec![e, string("YYYY-MM-DD HH:MI:SS")])
}

fn is_dateadd_day(e: &Expression) -> bool {
    dateadd_part(e).is_some_and(|p| p == "day")
}

/// `CAST(e AS DATE)`, as SqlRender's date rows write it.
fn as_date(e: Expression) -> Expression {
    cast(e, DataType::Date)
}

/// SqlRender's `COALESCE(@a, DATEADD(day,@b,@c))` and `COALESCE(@a, DATEADD(day,@b,@c),
/// DATEADD(day,@d,@e))` rows.
fn coalesce_dates(args: &mut [Expression]) {
    let n = args.len();
    if (n == 2 || n == 3) && args[1..].iter().all(is_dateadd_day) {
        for a in &mut args[1..] {
            *a = as_date(std::mem::replace(a, Expression::null()));
        }
    }
}

/// SqlRender's `case when DATEADD(day,@a,@b) > op_end_date then op_end_date else
/// DATEADD(day,@a,@b) end as end_date` row.
fn end_date_case(e: &mut Expression) {
    let Expression::Case(c) = e else { return };
    let op_end_date = |x: &Expression| matches!(x, Expression::Column(c) if c.table.is_none() && c.name.name.eq_ignore_ascii_case("op_end_date"));
    if c.operand.is_some() || c.whens.len() != 1 {
        return;
    }
    let Some(else_) = c.else_.as_ref() else {
        return;
    };
    let (when, then) = &c.whens[0];
    let Expression::Gt(gt) = when else { return };
    if !is_dateadd_day(&gt.left)
        || gt.left != *else_
        || !op_end_date(&gt.right)
        || !op_end_date(then)
    {
        return;
    }
    let Expression::Case(c) = e else { return };
    if let Expression::Gt(gt) = &mut c.whens[0].0 {
        gt.left = as_date(std::mem::replace(&mut gt.left, Expression::null()));
    }
    c.else_ = c.else_.take().map(as_date);
}

/// A bare column named `name` (case-insensitive).
fn is_column(e: &Expression, name: &str) -> bool {
    matches!(e, Expression::Column(c) if c.table.is_none() && !c.name.quoted && c.name.name.eq_ignore_ascii_case(name))
}

/// An item aliased `name` with `AS`.
fn is_aliased(e: &Expression, name: &str) -> bool {
    matches!(e, Expression::Alias(a) if a.alias_explicit_as && a.alias.name.eq_ignore_ascii_case(name))
}

/// SqlRender's `select @a as cohort_definition_id, person_id, start_date, end_date` (also
/// `design_hash`) and `select cohort_definition_id, subject_id, cohort_start_date,
/// cohort_end_date, @a as adjusted_start_date, @b as adjusted_end_date` rows, on a select
/// list that starts so.
fn cohort_dates(items: &mut [Expression]) {
    let ids = items.len() >= 4
        && (is_aliased(&items[0], "cohort_definition_id") || is_aliased(&items[0], "design_hash"))
        && is_column(&items[1], "person_id")
        && is_column(&items[2], "start_date");
    let end_date = |e: &Expression| match e {
        Expression::Alias(a) => is_column(&a.this, "end_date"),
        other => is_column(other, "end_date"),
    };
    if ids && end_date(&items[3]) {
        items[2] = as_date(std::mem::replace(&mut items[2], Expression::null()));
        match &mut items[3] {
            Expression::Alias(a) => {
                a.this = as_date(std::mem::replace(&mut a.this, Expression::null()))
            }
            other => *other = as_date(std::mem::replace(other, Expression::null())),
        }
        return;
    }
    let adjusted = items.len() >= 6
        && is_column(&items[0], "cohort_definition_id")
        && is_column(&items[1], "subject_id")
        && is_column(&items[2], "cohort_start_date")
        && is_column(&items[3], "cohort_end_date")
        && is_aliased(&items[4], "adjusted_start_date")
        && is_aliased(&items[5], "adjusted_end_date");
    if adjusted {
        for item in &mut items[4..6] {
            if let Expression::Alias(a) = item {
                a.this = as_date(std::mem::replace(&mut a.this, Expression::null()));
            }
        }
    }
}

/// SqlRender's `.DOMAIN ` row: a qualified name `domain` (any case) is `"DOMAIN"`.
fn quote_domain(name: &mut Identifier) {
    if !name.quoted && name.name.eq_ignore_ascii_case("domain") {
        name.name = "DOMAIN".to_string();
        name.quoted = true;
    }
}

/// SqlRender's `AS MIN`, `AS MAX` and `AS COUNT` rows: an alias written with `AS` and named
/// `min`, `max` or `count` (any case) is quoted upper case.
fn quote_aggregate_name(alias: &mut Identifier, explicit_as: bool) {
    let upper = alias.name.to_ascii_uppercase();
    if explicit_as && !alias.quoted && matches!(upper.as_str(), "MIN" | "MAX" | "COUNT") {
        alias.name = upper;
        alias.quoted = true;
    }
}

/// SqlRender's VALUES rows: `(VALUES (…), …) AS drvd(a, b)` in `s`'s `FROM` or a join →
/// `((SELECT NULL AS a, NULL AS b WHERE (0 = 1)) UNION ALL (SELECT …) UNION ALL …) AS
/// values_table`, and `drvd.a` in `s` → `values_table.a`.
fn values_table(mut s: Select) -> Select {
    let mut renamed = false;
    let items = s
        .from
        .iter_mut()
        .flat_map(|f| f.expressions.iter_mut())
        .chain(s.joins.iter_mut().map(|j| &mut j.this));
    for item in items {
        let Expression::Subquery(sub) = item else {
            continue;
        };
        let drvd = sub
            .alias
            .as_ref()
            .is_some_and(|a| !a.quoted && a.name.eq_ignore_ascii_case(DBPLYR_VALUES));
        if !drvd || !matches!(sub.this, Expression::Values(_)) || sub.column_aliases.is_empty() {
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
        let Expression::Values(values) = std::mem::replace(&mut sub.this, Expression::null())
        else {
            unreachable!("checked above")
        };
        let rows = values.expressions.into_iter().map(|row| {
            let mut one = Select::new();
            one.expressions = row.expressions;
            paren(Expression::Select(Box::new(one)))
        });
        sub.this = rows.fold(paren(Expression::Select(Box::new(head))), union_all);
        sub.alias = Some(Identifier::new(VALUES_TABLE));
        sub.alias_explicit_as = true;
        renamed = true;
    }
    if !renamed {
        return s;
    }
    let s = Expression::Select(Box::new(s));
    let s = transform_all(s, &|n| match n {
        Expression::Column(mut c) => {
            if let Some(t) = c.table.as_mut() {
                if !t.quoted && t.name.eq_ignore_ascii_case(DBPLYR_VALUES) {
                    *t = Identifier::new(VALUES_TABLE);
                }
            }
            Ok(Expression::Column(c))
        }
        other => Ok(other),
    });
    match s {
        Ok(Expression::Select(s)) => *s,
        _ => unreachable!("a renaming keeps the select"),
    }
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

/// `t` as written ([`super::types::as_written`]), pinned so polyglot's generic SQL does not
/// respell it.
fn as_written(t: &mut DataType) {
    if let Some(name) = super::types::as_written(t) {
        *t = named_type(&name);
    }
}

// ---------------------------------------------------------------------------------------------
// Target side

/// A cast's type as written where polyglot's generic SQL generator respells it, and IRIS's
/// `%EXACT` around each `GROUP BY` and `SELECT DISTINCT` item (see the module docs).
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
        Expression::Select(mut s) => {
            if let Some(g) = s.group_by.as_mut() {
                for x in &mut g.expressions {
                    if !is_exact(x) && !is_grouping(x) {
                        *x = exact(std::mem::replace(x, Expression::null()));
                    }
                }
            }
            if s.distinct && s.distinct_on.is_none() {
                for x in &mut s.expressions {
                    *x = distinct_item(std::mem::replace(x, Expression::null()));
                }
            }
            top_as_written(&mut s, &d)?;
            Ok(Expression::Select(s))
        }
        other => Ok(other),
    })
}

/// `TOP n` as written (no iris row; polyglot's generic writer turns it into `LIMIT n`): the
/// clause is printed in front of the first select item. `TOP … PERCENT` / `WITH TIES` are
/// printed as `TOP` by polyglot itself.
fn top_as_written(s: &mut Select, d: &Dialect) -> polyglot_sql::Result<()> {
    let plain = s.top.as_ref().is_some_and(|t| !t.percent && !t.with_ties);
    if !plain || s.limit.is_some() || s.offset.is_some() || s.fetch.is_some() {
        return Ok(());
    }
    let Some(first) = s.expressions.first_mut() else {
        return Ok(());
    };
    let top = s.top.take().expect("checked above");
    let n = d.generate(&top.this)?;
    let wrapped = matches!(top.this, Expression::Paren(_) | Expression::Subquery(_));
    let n = if top.parenthesized && !wrapped {
        format!("({n})")
    } else {
        n
    };
    let item = d.generate(first)?;
    *first = Expression::Raw(Raw {
        sql: format!("TOP {n} {item}"),
    });
    Ok(())
}

fn exact(e: Expression) -> Expression {
    call(EXACT, vec![e])
}

fn is_exact(e: &Expression) -> bool {
    matches!(e, Expression::Function(f) if f.name.eq_ignore_ascii_case(EXACT))
}

/// `ROLLUP`, `CUBE`, `GROUPING SETS`: kept as written (see the module docs).
fn is_grouping(e: &Expression) -> bool {
    match e {
        Expression::Rollup(_) | Expression::Cube(_) | Expression::GroupingSets(_) => true,
        // polyglot's T-SQL parser reads `ROLLUP(a)` / `CUBE(a)` as calls.
        Expression::Function(f) => ["ROLLUP", "CUBE", "GROUPING SETS"]
            .iter()
            .any(|g| f.name.eq_ignore_ascii_case(g)),
        _ => false,
    }
}

/// A `SELECT DISTINCT` item as SqlRender's `__SD_ITEM__` rows write it: `*`, `t.*` and `NULL`
/// as written; a column `%EXACT(t.c) AS c`; an aliased item `%EXACT(x) AS y`; anything else
/// `%EXACT(x)`.
fn distinct_item(e: Expression) -> Expression {
    let aliased = |this: Expression, alias: Identifier| {
        Expression::Alias(Box::new(Alias {
            alias_explicit_as: true,
            ..Alias::new(this, alias)
        }))
    };
    match e {
        Expression::Star(_) | Expression::Null(_) => e,
        Expression::Column(ref c) if c.name.name == "*" => e,
        Expression::Column(ref c) => {
            let alias = c.name.clone();
            aliased(exact(e), alias)
        }
        Expression::Dot(ref d) => {
            let alias = d.field.clone();
            aliased(exact(e), alias)
        }
        Expression::Alias(mut a) => {
            if !is_exact(&a.this) {
                a.this = exact(a.this);
            }
            a.alias_explicit_as = true;
            Expression::Alias(a)
        }
        x if is_exact(&x) => x,
        other => exact(other),
    }
}

/// Last target pass: the statement-level rules (see the module docs). A statement SqlRender
/// writes in a shape polyglot has no node for becomes a `Command` printed from the translated
/// nodes by the write dialect's generator.
pub(crate) fn statements(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let d = writer(ctx)?;
    match e {
        Expression::CreateTable(ct) => create_table(*ct, &d),
        Expression::AlterTable(a) => {
            let alter_column = a.actions.len() == 1
                && matches!(a.actions[0], AlterTableAction::AlterColumn { .. });
            if alter_column {
                return alter_column_type(*a, &d);
            }
            alter_table(*a, &d)
        }
        Expression::CreateIndex(mut c) => {
            // SqlRender's `CREATE CLUSTERED INDEX …;` and `CREATE INDEX … WHERE @b;` rows.
            let plain = !c.unique && c.include_columns.is_empty();
            if plain && c.clustered.as_deref() == Some("CLUSTERED") && c.where_clause.is_none() {
                c.clustered = None;
            } else if plain && c.clustered.is_none() {
                c.where_clause = None;
            }
            Ok(Expression::CreateIndex(c))
        }
        Expression::DropIndex(x) => {
            let mut text = String::from("DROP INDEX ");
            if x.if_exists {
                text.push_str("IF EXISTS ");
            }
            text.push_str(&table_name(&x.name, &d)?);
            if let Some(t) = &x.table {
                text.push_str(" ON ");
                text.push_str(&table_name(t, &d)?);
            }
            command(text)
        }
        // `UPDATE STATISTICS`, which `statements::rewrite` makes an `ANALYZE`.
        Expression::Analyze(a) => match a.this.as_deref() {
            Some(t) => command(format!("TUNE TABLE {}", d.generate(t)?)),
            None => Ok(Expression::Analyze(a)),
        },
        Expression::Truncate(t) if t.extra_tables.is_empty() => {
            command(format!("DELETE FROM {}", table_name(&t.table, &d)?))
        }
        other => Ok(other),
    }
}

/// `ALTER TABLE t ALTER COLUMN a <type>`, T-SQL's spelling, which IRIS reads (polyglot writes
/// `SET DATA TYPE`).
fn alter_column_type(
    a: polyglot_sql::expressions::AlterTable,
    d: &Dialect,
) -> polyglot_sql::Result<Expression> {
    let AlterTableAction::AlterColumn {
        name,
        action:
            AlterColumnAction::SetDataType {
                data_type: DataType::Custom { name: ty },
                using: None,
                collate: None,
                nullable,
            },
        ..
    } = &a.actions[0]
    else {
        return Ok(Expression::AlterTable(Box::new(a)));
    };
    let column = d.generate(&Expression::Identifier(name.clone()))?;
    let null = match nullable {
        None => "",
        Some(true) => " NULL",
        Some(false) => " NOT NULL",
    };
    command(format!(
        "ALTER TABLE {} ALTER COLUMN {column} {ty}{null}",
        table_name(&a.name, d)?
    ))
}

/// A `CREATE TABLE` (see the module docs): an emulated temp table with a column list is
/// `GLOBAL TEMPORARY`, a leftover table of its name dropped first; the parentheses around a
/// query with an `ORDER BY` go; column types as written.
fn create_table(mut ct: CreateTable, d: &Dialect) -> polyglot_sql::Result<Expression> {
    let temp = take_with_property(&mut ct, EMULATED_TEMP).is_some();
    if ct.as_select_parenthesized && ct.as_select.as_ref().is_some_and(has_order_by) {
        ct.as_select_parenthesized = false;
    }
    let columns = ct.as_select.is_none() && !ct.columns.is_empty();
    if !(temp && columns) {
        return types_as_written(Expression::CreateTable(Box::new(ct)), d);
    }
    ct.table_modifier = Some(GLOBAL_TEMPORARY.to_string());
    let drop = !ct.if_not_exists;
    let name = table_name(&ct.name, d)?;
    let create = match types_as_written(Expression::CreateTable(Box::new(ct)), d)? {
        Expression::Command(c) => c.this,
        other => d.generate(&other)?,
    };
    if drop {
        command(format!("DROP TABLE IF EXISTS {name};\n{create}"))
    } else {
        command(create)
    }
}

fn has_order_by(q: &Expression) -> bool {
    match q {
        Expression::Select(s) => s.order_by.is_some(),
        Expression::Union(u) => u.order_by.is_some(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::tr;
    use crate::dialect::TargetDialect;

    fn iris(sql: &str) -> String {
        tr(sql, TargetDialect::Iris)
    }

    #[test]
    fn smoke() {
        assert_eq!(iris("SELECT 1;"), "SELECT 1;");
    }

    /// SqlRender has no iris row for these: as written (polyglot would respell them).
    #[test]
    fn kept_as_written() {
        assert_eq!(iris("SELECT TOP 10 a FROM t;"), "SELECT TOP 10 a FROM t;");
        assert_eq!(
            iris("SELECT TOP (1) a AS x FROM t;"),
            "SELECT TOP (1) a AS x FROM t;"
        );
        assert_eq!(
            iris("SELECT * FROM t WHERE a IN (SELECT TOP 1 b FROM u);"),
            "SELECT * FROM t WHERE a IN (SELECT TOP 1 b FROM u);"
        );
        assert_eq!(
            iris("SELECT ISNULL(a, 0), COALESCE(a, 0), COALESCE(a, b, 0) FROM t;"),
            "SELECT ISNULL(a, 0), COALESCE(a, 0), COALESCE(a, b, 0) FROM t;"
        );
        assert_eq!(
            iris("SELECT LEN(a), GETDATE(), LOG(a), LOG(a, 2), RAND(1), CHARINDEX('a', b) FROM t;"),
            "SELECT LEN(a), GETDATE(), LOG(a), LOG(a, 2), RAND(1), CHARINDEX('a', b) FROM t;"
        );
        assert_eq!(
            iris("SELECT TRY_CONVERT(INT, a) FROM t;"),
            "SELECT TRY_CONVERT(INT, a) FROM t;"
        );
        let types = "CREATE TABLE t (a INT, b INTEGER, c BIGINT, d FLOAT, e VARCHAR(MAX), \
                     f NVARCHAR(10), g DATETIME, h DATETIME2, i TEXT, j BIT, k DECIMAL(10,2), l REAL);";
        assert_eq!(iris(types), types);
        assert_eq!(
            iris("ALTER TABLE t ADD c INT, d VARCHAR(5);"),
            "ALTER TABLE t ADD c INT, d VARCHAR(5);"
        );
        assert_eq!(
            iris("ALTER TABLE t ALTER COLUMN c BIGINT;"),
            "ALTER TABLE t ALTER COLUMN c BIGINT;"
        );
        assert_eq!(
            iris("ALTER TABLE t ALTER COLUMN c BIGINT NOT NULL;"),
            "ALTER TABLE t ALTER COLUMN c BIGINT NOT NULL;"
        );
        assert_eq!(iris("DROP INDEX i ON t;"), "DROP INDEX i ON t;");
        assert_eq!(
            iris("DROP INDEX IF EXISTS i ON t;"),
            "DROP INDEX IF EXISTS i ON t;"
        );
        assert_eq!(
            iris("CREATE NONCLUSTERED INDEX i ON t (a);"),
            "CREATE NONCLUSTERED INDEX i ON t(a);"
        );
        assert_eq!(
            iris("CREATE UNIQUE INDEX i ON t (a);"),
            "CREATE UNIQUE INDEX i ON t(a);"
        );
        assert_eq!(iris("USE cdm;"), "USE cdm;");
        // `date_guard`: a date call SqlRender has no iris row for stays as written.
        assert_eq!(
            iris("SELECT DATEADD(hour, 1, d) AS e, CAST(DATEADD(hour, 1, d) AS DATE) FROM t;"),
            "SELECT DATEADD(hour, 1, d) AS e, CAST(DATEADD(hour, 1, d) AS DATE) FROM t;"
        );
    }

    #[test]
    fn functions() {
        assert_eq!(
            iris("SELECT TRY_CAST(a AS INT), IIF(a > 1, 'x', 'y') FROM t;"),
            "SELECT CAST(a AS INT), CASE WHEN a > 1 THEN 'x' ELSE 'y' END FROM t;"
        );
        assert_eq!(
            iris("SELECT COUNT_BIG(DISTINCT a), STDEV(a), STDEV_POP(a), STDEV_SAMP(a), EOMONTH(d) FROM t;"),
            "SELECT COUNT(DISTINCT a), STDDEV(a), STDDEV_POP(a), STDDEV_SAMP(a), LAST_DAY(d) FROM t;"
        );
        assert_eq!(
            iris("SELECT NEWID(), RAND() FROM t;"),
            "SELECT $TSQL_NEWID(), $TSQL_NEWID() FROM t;"
        );
        assert_eq!(
            iris("SELECT CONCAT(a, b, c), CONCAT(a), 'a' + b, CAST(a AS NVARCHAR(5)) + b FROM t;"),
            "SELECT a || b || c, CONCAT(a), 'a' || b, CAST(a AS NVARCHAR(5)) || b FROM t;"
        );
        assert_eq!(
            iris("SELECT DATEFROMPARTS(y, m, d) FROM t;"),
            "SELECT TO_DATE(TO_CHAR(y, 'FM0000') || '-' || TO_CHAR(m, 'FM00') || '-' || \
             TO_CHAR(d, 'FM00'), 'YYYY-MM-DD') FROM t;"
        );
        assert_eq!(
            iris("SELECT DATETIMEFROMPARTS(y, m, d, h, mi, s, 0) FROM t;"),
            "SELECT TO_TIMESTAMP(TO_CHAR(y, 'FM0000') || '-' || TO_CHAR(m, 'FM00') || '-' || \
             TO_CHAR(d, 'FM00') || ' ' || TO_CHAR(h, 'FM00') || ':' || TO_CHAR(mi, 'FM00') || ':' \
             || TO_CHAR(s, 'FM00') || '.' || TO_CHAR(0, 'FM000'), 'YYYY-MM-DD HH24:MI:SS.FF') FROM t;"
        );
        assert_eq!(
            iris("SELECT CONVERT(DATE, '20200101'), CAST('20200101' AS DATE) FROM t;"),
            "SELECT TO_DATE('20200101', 'YYYYMMDD'), TO_DATE('20200101', 'YYYYMMDD') FROM t;"
        );
        assert_eq!(
            iris("SELECT a FROM t WHERE a NOT IN (1, 2);"),
            "SELECT a FROM t WHERE NOT a IN (1, 2);"
        );
    }

    #[test]
    fn dates() {
        assert_eq!(
            iris("SELECT DATEADD(day, 1, d) AS e, CAST(DATEADD(dd, 1, d) AS DATE) FROM t;"),
            "SELECT TO_DATE(DATEADD(day, 1, d), 'YYYY-MM-DD HH:MI:SS') AS e, \
             CAST(TO_DATE(DATEADD(dd, 1, d), 'YYYY-MM-DD HH:MI:SS') AS DATE) FROM t;"
        );
        for part in ["d", "m", "mm", "yy", "yyyy"] {
            assert_eq!(
                iris(&format!("SELECT DATEADD({part}, 1, d) AS e FROM t;")),
                format!(
                    "SELECT TO_DATE(DATEADD({part}, 1, d), 'YYYY-MM-DD HH:MI:SS') AS e FROM t;"
                )
            );
        }
        // SqlRender's row needs the `DATEADD` right before `AS`.
        assert_eq!(
            iris("SELECT (DATEADD(day, 1, d)) AS e FROM t;"),
            "SELECT (DATEADD(day, 1, d)) AS e FROM t;"
        );
        assert_eq!(
            iris("SELECT COALESCE(a, DATEADD(day, 1, d)) FROM t;"),
            "SELECT COALESCE(a, CAST(DATEADD(day, 1, d) AS DATE)) FROM t;"
        );
        assert_eq!(
            iris("SELECT COALESCE(a, DATEADD(day, 1, d), DATEADD(day, 2, d)) FROM t;"),
            "SELECT COALESCE(a, CAST(DATEADD(day, 1, d) AS DATE), CAST(DATEADD(day, 2, d) AS DATE)) FROM t;"
        );
        assert_eq!(
            iris("SELECT COALESCE(a, b, DATEADD(day, 1, d)) FROM t;"),
            "SELECT COALESCE(a, b, DATEADD(day, 1, d)) FROM t;"
        );
        assert_eq!(
            iris(
                "SELECT CASE WHEN DATEADD(day, 1, d) > op_end_date THEN op_end_date \
                 ELSE DATEADD(day, 1, d) END AS end_date FROM t;"
            ),
            "SELECT CASE WHEN CAST(DATEADD(day, 1, d) AS DATE) > op_end_date THEN op_end_date \
             ELSE CAST(DATEADD(day, 1, d) AS DATE) END AS end_date FROM t;"
        );
        assert_eq!(
            iris("SELECT a AS design_hash, person_id, start_date, end_date FROM t;"),
            "SELECT a AS design_hash, person_id, CAST(start_date AS DATE), CAST(end_date AS DATE) FROM t;"
        );
        assert_eq!(
            iris(
                "SELECT cohort_definition_id, subject_id, cohort_start_date, cohort_end_date, \
                 a AS adjusted_start_date, b AS adjusted_end_date FROM t;"
            ),
            "SELECT cohort_definition_id, subject_id, cohort_start_date, cohort_end_date, \
             CAST(a AS DATE) AS adjusted_start_date, CAST(b AS DATE) AS adjusted_end_date FROM t;"
        );
    }

    #[test]
    fn names() {
        assert_eq!(
            iris("SELECT c.domain FROM cdm.domain AS c;"),
            "SELECT c.\"DOMAIN\" FROM cdm.\"DOMAIN\" AS c;"
        );
        assert_eq!(
            iris("SELECT MIN(a) AS min, MAX(a) AS max, COUNT(a) AS count FROM t AS max;"),
            "SELECT MIN(a) AS \"MIN\", MAX(a) AS \"MAX\", COUNT(a) AS \"COUNT\" FROM t AS \"MAX\";"
        );
        assert_eq!(
            iris("SELECT drvd.a FROM (VALUES (1, 2)) AS drvd(a, b);"),
            "SELECT values_table.a FROM ((SELECT NULL AS a, NULL AS b WHERE (0 = 1)) \
             UNION ALL (SELECT 1, 2)) AS values_table;"
        );
        assert_eq!(
            iris("SELECT t.a FROM t JOIN (VALUES (1, 2)) AS drvd(a, b) ON t.a = drvd.a;"),
            "SELECT t.a FROM t JOIN ((SELECT NULL AS a, NULL AS b WHERE (0 = 1)) \
             UNION ALL (SELECT 1, 2)) AS values_table ON t.a = values_table.a;"
        );
        // IRIS rejects `[`.
        assert_eq!(
            iris("SELECT [a b], [c] FROM t;"),
            "SELECT \"a b\", \"c\" FROM t;"
        );
    }

    #[test]
    fn exact() {
        assert_eq!(
            iris("SELECT a, COUNT(*) FROM t GROUP BY a, b;"),
            "SELECT a, COUNT(*) FROM t GROUP BY %EXACT(a), %EXACT(b);"
        );
        assert_eq!(
            iris("SELECT DISTINCT a, d AS e, b.c, a + 1, NULL, * FROM t;"),
            "SELECT DISTINCT %EXACT(a) AS a, %EXACT(d) AS e, %EXACT(b.c) AS c, %EXACT(a + 1), NULL, * FROM t;"
        );
        // Beyond SqlRender: its rows write these as invalid SQL (rejected by IRIS).
        assert_eq!(
            iris("SELECT DISTINCT 'x' AS 'y', a % 2, @p, a b FROM t;"),
            "SELECT DISTINCT %EXACT('x') AS \"y\", %EXACT(a % 2), %EXACT(@p), %EXACT(a) AS b FROM t;"
        );
        assert_eq!(
            iris("SELECT DISTINCT TOP 10 a FROM t ORDER BY a;"),
            "SELECT DISTINCT TOP 10 %EXACT(a) AS a FROM t ORDER BY a;"
        );
        // Beyond SqlRender: only the `GROUP BY` items; `ROLLUP` fails loudly in IRIS.
        assert_eq!(
            iris("SELECT a FROM t GROUP BY a EXCEPT SELECT a FROM u;"),
            "SELECT a FROM t GROUP BY %EXACT(a) EXCEPT SELECT a FROM u;"
        );
        assert_eq!(
            iris("SELECT a FROM t GROUP BY ROLLUP(a);"),
            "SELECT a FROM t GROUP BY ROLLUP (a);"
        );
    }

    #[test]
    fn statements() {
        assert_eq!(iris("TRUNCATE TABLE t;"), "DELETE FROM t;");
        assert_eq!(iris("UPDATE STATISTICS t;"), "TUNE TABLE t;");
        assert_eq!(
            iris("CREATE CLUSTERED INDEX i ON t (a);"),
            "CREATE INDEX i ON t(a);"
        );
        assert_eq!(
            iris("CREATE INDEX i ON t (a) WHERE a > 1;"),
            "CREATE INDEX i ON t(a);"
        );
        assert_eq!(
            iris("CREATE TABLE t AS (SELECT a FROM u ORDER BY a);"),
            "CREATE TABLE t AS SELECT a FROM u ORDER BY a;"
        );
        // Beyond SqlRender (its rows need the `;`): unterminated statements too.
        assert_eq!(iris("TRUNCATE TABLE t"), "DELETE FROM t");
        assert_eq!(iris("UPDATE STATISTICS t"), "TUNE TABLE t");
        assert_eq!(
            iris("CREATE CLUSTERED INDEX i ON t (a)"),
            "CREATE INDEX i ON t(a)"
        );
        assert_eq!(
            iris("SELECT a FROM t GROUP BY a"),
            "SELECT a FROM t GROUP BY %EXACT(a)"
        );
        assert_eq!(
            iris("SELECT a INTO #t FROM u"),
            "CREATE GLOBAL TEMPORARY TABLE abcdefght AS SELECT a FROM u"
        );
        // Beyond SqlRender: its `IF OBJECT_ID … IS NULL` text is left in front of the table.
        assert_eq!(
            iris("IF OBJECT_ID('tempdb..#t', 'U') IS NULL CREATE TABLE #t (a INT);"),
            "CREATE GLOBAL TEMPORARY TABLE IF NOT EXISTS abcdefght (a INT);"
        );
        // Beyond SqlRender: IRIS rejects the table hint SqlRender keeps.
        assert_eq!(iris("SELECT * FROM t WITH (NOLOCK);"), "SELECT * FROM t;");
        // Beyond SqlRender: IRIS rejects a multi-row `VALUES`, which SqlRender keeps.
        assert_eq!(
            iris("INSERT INTO t (a, b) VALUES (1, 'x'), (2, NULL);"),
            "INSERT INTO t (a, b) SELECT 1, 'x' UNION ALL SELECT 2, NULL;"
        );
        // Also more rows than polyglot's depth limit (4096) allows in a left-deep chain.
        let rows = |sep: &str, row: &dyn Fn(usize) -> String| {
            (0..5000).map(row).collect::<Vec<_>>().join(sep)
        };
        assert_eq!(
            iris(&format!(
                "INSERT INTO t (a) VALUES {};",
                rows(", ", &|i| format!("({i})"))
            )),
            format!(
                "INSERT INTO t (a) {};",
                rows(" UNION ALL ", &|i| format!("SELECT {i}"))
            )
        );
        assert_eq!(
            iris("INSERT INTO t (a) VALUES (1);"),
            "INSERT INTO t (a) VALUES (1);"
        );
        // Beyond SqlRender: its `TO_DATE(a, 112, 'YYYYMMDD')` is rejected by IRIS, which reads
        // the `CONVERT` with its style (checked in the IRIS container).
        assert_eq!(
            iris("SELECT CONVERT(DATE, a, 112) FROM t;"),
            "SELECT CONVERT(DATE, a, 112) FROM t;"
        );
    }
}
