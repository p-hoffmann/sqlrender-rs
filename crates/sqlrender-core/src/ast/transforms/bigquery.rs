//! BigQuery. SqlRender writes BigQuery SQL in three steps: `BigQuerySparkTranslate.translatebigQuery`
//! on the T-SQL text (lower case everywhere but in literals, CTE column lists as select-list
//! aliases, `GROUP BY` / `ORDER BY` expressions as select-list ordinals), then its bigquery
//! rows of `replacementPatterns.csv`, then `StringUtils.replaceWithConcat` (a literal holding a
//! quote as a `CONCAT`, see `concat::replace_with_concat`). The rules below are those, applied
//! to the parse tree.
//!
//! **Case** ([`lower_case`], source side, first): every unquoted identifier and function name
//! in lower case, as `bigQueryLowerCase` writes them; string literals, quoted names and
//! unrendered `@parameters` keep their case. The write dialect prints keywords in lower case
//! too (`ohdsi_dialect::writer_settings`); the text SqlRender's rows put in (`DATE_ADD`,
//! `INT64`, `CREATE TABLE … AS`) keeps SqlRender's case.
//!
//! **CTE column lists** ([`cte_aliases`], `bigQueryAliasCommonTableExpressions`): `WITH c (x,
//! y) AS (SELECT a, b AS q …)` → `WITH c AS (SELECT a AS x, b AS y …)`; with a set operation,
//! the first `SELECT` gets the aliases. A `*` gets one too, as in SqlRender (`SELECT * AS x`),
//! which BigQuery rejects: dropping the list instead would silently bind the names to other
//! columns.
//!
//! **Select-list references** ([`select_list_references`],
//! `bigQueryConvertSelectListReferences`): in a `SELECT … FROM …` (and a set operation's
//! `ORDER BY`), each `GROUP BY` / `ORDER BY` element that is not a qualified column (`t.a`)
//! and matches a select-list expression (its alias left out) becomes that expression's
//! ordinal. SqlRender takes the first expression that contains the element; here an
//! expression equal to it comes first, then the first that contains it: SqlRender's `SELECT
//! f(a), a … GROUP BY f(a), a` becomes `GROUP BY 1, 1`, which leaves `a` ungrouped and fails,
//! ours `GROUP BY 1, 2`. A bare column (`a`) is replaced only by an expression equal to it:
//! SqlRender also takes one that contains it, so `SELECT CONCAT(a, ': ', b) AS l, c … ORDER
//! BY a, c` orders by `l` and `SELECT CONCAT(a, b), COUNT(*) … GROUP BY a, b` groups by
//! `CONCAT(a, b)` (`GROUP BY 1, 1`), a different order or grouping (seen on the BigQuery
//! emulator; `concept_labels` in `tests/exec_bigquery.rs` returns the wrong rows with
//! SqlRender's ordinals); the column stays as written, which BigQuery reads. SqlRender
//! only rewrites a `SELECT` ended by `;`, `)`, `HAVING` or `ORDER BY`; here every one is (the
//! ordinal means the same expression).
//!
//! **Functions and types** ([`rewrite`], source side), as SqlRender writes them:
//!
//! | T-SQL | BigQuery |
//! |---|---|
//! | `DATEADD(d\|dd\|day, n, x)`, `DATEADD(m\|mm\|month, …)` | `DATE_ADD(<x as a date>, INTERVAL n DAY)`, `… MONTH)` |
//! | `DATEADD(yy\|yyyy\|year, n, x)` | `DATE_ADD(x, INTERVAL n YEAR)` |
//! | `DATEADD(hour\|minute\|second, n, x)` | `DATETIME_ADD(CAST(x AS DATETIME), INTERVAL n HOUR)`, … |
//! | `DATEDIFF(d\|dd\|day, s, e)` | `DATE_DIFF(<e as a date>, <s as a date>, DAY)` |
//! | `DATEDIFF(yy\|yyyy\|year, s, e)` | `(EXTRACT(YEAR from <e>) - EXTRACT(YEAR from <s>))` |
//! | `DATEDIFF(m\|mm\|month, s, e)` | the whole months from `s` to `e` (SqlRender's formula) |
//! | `DATEDIFF(hour\|minute\|second, s, e)` | `DATETIME_DIFF(DATETIME_TRUNC(CAST(e AS DATETIME), HOUR), …, HOUR)`, … |
//! | `DATEPART(year\|month\|day, d)`, `YEAR(d)`, `MONTH(d)`, `DAY(d)` | `EXTRACT(YEAR FROM d)`, … |
//! | a count `n.0` in the above | `n` |
//! | `CAST(a AS DATE)`, `DATE(a)` | `IF(SAFE_CAST(a AS DATE) IS NULL,PARSE_DATE('%Y%m%d', cast(a AS STRING)),SAFE_CAST(a AS DATE))` (`<a as a date>`) |
//! | `CAST(CONCAT(…) AS DATE)` | `parse_date('%Y%m%d', concat(…))` |
//! | `TRY_CAST(a AS t)` | `CAST(a AS t)` |
//! | `IIF(c, a, b)` | `CASE WHEN c THEN a ELSE b END` |
//! | `ISNUMERIC(a)` | `CASE WHEN SAFE_CAST(a AS FLOAT64) IS NULL THEN 0 ELSE 1 END` |
//! | `CONVERT(VARBINARY, a, 1)` | `safe_cast(concat('0x', a) as int64)` |
//! | `STDEV` / `LEN` / `COUNT_BIG` / `ISNULL` / `NEWID()` / `GETDATE()` | `STDDEV` / `LENGTH` / `COUNT` / `IFNULL` / `GENERATE_UUID()` / `CURRENT_DATE()` |
//! | `HASHBYTES('MD5', a)` / `CHARINDEX(a, b)` | `md5(a)` / `STRPOS(b, a)` |
//! | `LEFT(s, n)` / `RIGHT(s, n)` | `SUBSTR(s,0,n)` / `SUBSTR(s,-n)` |
//! | `DATEFROMPARTS(y, m, d)` / `EOMONTH(d)` | `DATE(y, m, d)` / `DATE_SUB(DATE_TRUNC(DATE_ADD(d, INTERVAL 1 MONTH), MONTH), INTERVAL 1 DAY)` |
//! | `COALESCE(<integer>, a)`, `COALESCE(a, <integer>)` | `coalesce(<integer>, cast(a as int64))`, … |
//! | `CAST(a % b AS INT)` | `CAST(MOD(a, b) AS INT64)` |
//! | `a + b` (strings), `CONCAT(…) + b` | `CONCAT(a, b)`, `CONCAT(…, b)`; a `CONCAT` first or last in a `CONCAT` is merged into it |
//! | `INT`, `INTEGER`, `BIGINT` / `FLOAT` / `DOUBLE PRECISION` / `DECIMAL(p, s)` (in a cast) | `int64` / `float64` / `FLOAT64` / `float64` |
//! | `INT`, `INTEGER`, `BIGINT` / `FLOAT` / `DOUBLE PRECISION` (elsewhere) | `INT64` / `FLOAT64` / `FLOAT64` |
//! | `VARCHAR[(n)]`, `CHAR[(n)]` / `DATETIME2` | `STRING` / `datetime` |
//! | `a AS "b"` | `a AS b` |
//! | a select-list alias `qN` (`AS q01`), and each column so named | `val_qN` |
//! | `FROM (VALUES (…), …) AS drvd(a, b)` | `FROM (SELECT NULL AS a, NULL AS b UNION ALL SELECT … LIMIT 999999 OFFSET 1) AS values_table` |
//! | a column's `NULL`, its `DEFAULT <integer>` / `DEFAULT GETDATE()` (`CREATE TABLE`) | nothing |
//!
//! Beyond SqlRender, each because its output would fail on BigQuery: `NVARCHAR`, `NCHAR`,
//! `TEXT` and `NTEXT` become `STRING` (SqlRender keeps them); the count in `SUBSTR(s,-n)` is
//! parenthesised when it is not a single term (SqlRender writes `-n + 1`); a chain of `+` is one
//! `CONCAT` of every operand (SqlRender nests a second `CONCAT` and drops the space before a
//! later literal's first word: `'a ' + b + ' c' + d` → `CONCAT('a ', b, CONCAT('c', …)…)`); a
//! bracketed name (`[a b]`) is quoted (SqlRender keeps the brackets); every column named like
//! a renamed `qN` alias is renamed (SqlRender only one right after a `(`).
//!
//! **Statements** ([`statements`], target side, last), each in SqlRender's layout:
//! - `[WITH …] SELECT … INTO t FROM …` → `CREATE TABLE t AS\nSELECT\n…\nFROM\n…` (with a `WITH`,
//!   `CREATE TABLE t AS WITH … SELECT … FROM …`); temp tables are emulated
//!   (`TempStrategy::Emulated`, see `temp_tables`) and their `CREATE TABLE` first drops a
//!   leftover table (`DROP TABLE IF EXISTS`).
//! - `IF OBJECT_ID('t', 'U') IS NOT NULL DROP TABLE t` → `DROP TABLE IF EXISTS t`.
//! - `TRUNCATE TABLE t` → `DELETE FROM t WHERE True`.
//! - `CREATE INDEX …`, `DROP INDEX …` → `-- bigquery does not support indexes`; `UPDATE
//!   STATISTICS t` → `-- big query does not support such functionality`. Also a `CLUSTERED`,
//!   `NONCLUSTERED` or `UNIQUE` index, which SqlRender keeps and BigQuery rejects (it has no
//!   `CREATE INDEX`).
//!
//! SqlRender's statement patterns end in `;`, so it leaves an unterminated `SELECT … INTO` as
//! written, which BigQuery rejects; here it gets the same translation as a terminated one.

use super::build::{number, string_value, target_func};
use super::concat::is_concatenation;
use super::shared::{command, remove_property, table_name, writer};
use super::temp_tables::{drop_if_exists, rename_tables, EMULATED_TEMP};
use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use crate::tokenize::tokenize_sql;
use polyglot_sql::expressions::{
    Alias, AlterTableAction, Cast, ColumnConstraint, ColumnDef, ConstraintType, Cte, DataType,
    Function, Identifier, Literal, OrderBy, Raw, Select, Subquery, TableRef, VarArgFunc, With,
};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{Dialect, DialectType, Expression};
use std::cell::{Cell, RefCell};

const BQ: TargetDialect = TargetDialect::BigQuery;

/// Name prefix of a call printed as its template (see [`template`]).
pub(super) const TEMPLATE: &str = "ohdsi:template:";

/// What SqlRender writes for `CREATE INDEX` and `DROP INDEX`.
const NO_INDEXES: &str = "-- bigquery does not support indexes";

/// What SqlRender writes for `UPDATE STATISTICS`.
const NO_STATISTICS: &str = "-- big query does not support such functionality";

/// SqlRender's text for `CAST(x AS DATE)` (`{0}` is `x`).
const DATE_CAST: &str = "IF(SAFE_CAST({0}  AS DATE) IS NULL,PARSE_DATE('%Y%m%d', cast({0}  AS \
                         STRING)),SAFE_CAST({0}  AS DATE))";

// ---------------------------------------------------------------------------------------------
// Templates

/// `text` with `{i}` standing for the `i`th of `args`, printed so by [`spelling`] once the
/// arguments are translated (each generated by the write dialect). The call carries the
/// target as its source dialect, so polyglot neither transforms nor respells it.
fn template(text: &str, args: Vec<Expression>) -> Expression {
    target_func(BQ, &format!("{TEMPLATE}{text}"), args)
}

/// `name(args…)`, printed so by [`spelling`] (the write dialect prints other function names in
/// lower case).
fn call(name: &str, args: Vec<Expression>) -> Expression {
    target_func(BQ, name, args)
}

/// `f` as a [`call`] named `name`, every other field (`DISTINCT`, …) kept.
fn renamed(mut f: Function, name: &str) -> Expression {
    f.name = name.to_string();
    f.qualified_name.clear();
    super::build::pin_to_target(&mut f, BQ);
    Expression::Function(Box::new(f))
}

/// The text of a [`template`] call.
fn template_text(text: &str, args: &[Expression], d: &Dialect) -> polyglot_sql::Result<String> {
    let args = args
        .iter()
        .map(|a| d.generate(a))
        .collect::<polyglot_sql::Result<Vec<_>>>()?;
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let Some(len) = rest[open..].find('}') else {
            break;
        };
        out.push_str(&rest[..open]);
        let slot = &rest[open..open + len + 1];
        match slot[1..slot.len() - 1]
            .parse::<usize>()
            .ok()
            .and_then(|i| args.get(i))
        {
            Some(a) => out.push_str(a),
            None => out.push_str(slot),
        }
        rest = &rest[open + len + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Source side: `translatebigQuery`

/// `bigQueryLowerCase`: every unquoted identifier and function name in lower case (see the
/// module docs). A name starting with `@` (an unrendered parameter) keeps its case, as do the
/// calls our passes made (`ohdsi…`).
pub(crate) fn lower_case(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let table = |t: &mut TableRef| {
        low(&mut t.name);
        t.schema.iter_mut().for_each(low);
        t.catalog.iter_mut().for_each(low);
        t.alias.iter_mut().for_each(low);
        t.column_aliases.iter_mut().for_each(low);
    };
    // `@schema.#T`: the parameter keeps its case, the rest does not.
    let stage = |s: &mut String| {
        let keep = if s.starts_with('@') {
            s.find('.').unwrap_or(s.len())
        } else {
            0
        };
        let rest = s[keep..].to_lowercase();
        s.truncate(keep);
        s.push_str(&rest);
    };
    let e = rename_tables(e, &table, &low, &stage)?;
    transform_all(e, &|n| {
        Ok(match n {
            Expression::Column(mut c) => {
                low(&mut c.name);
                Expression::Column(c)
            }
            Expression::Identifier(mut i) => {
                low(&mut i);
                Expression::Identifier(i)
            }
            Expression::Alias(mut a) => {
                low(&mut a.alias);
                a.column_aliases.iter_mut().for_each(low);
                Expression::Alias(a)
            }
            Expression::Subquery(mut s) => {
                s.alias.iter_mut().for_each(low);
                s.column_aliases.iter_mut().for_each(low);
                Expression::Subquery(s)
            }
            Expression::Function(mut f) => {
                if !f.name.starts_with("ohdsi") && !f.quoted {
                    f.name = f.name.to_lowercase();
                }
                Expression::Function(f)
            }
            Expression::Star(mut s) => {
                s.table.iter_mut().for_each(low);
                Expression::Star(s)
            }
            Expression::Dot(mut d) => {
                low(&mut d.field);
                Expression::Dot(d)
            }
            Expression::Select(mut s) => {
                low_with(&mut s.with);
                for j in &mut s.joins {
                    j.using.iter_mut().for_each(low);
                }
                Expression::Select(s)
            }
            Expression::Union(mut q) => {
                low_with(&mut q.with);
                Expression::Union(q)
            }
            Expression::Intersect(mut q) => {
                low_with(&mut q.with);
                Expression::Intersect(q)
            }
            Expression::Except(mut q) => {
                low_with(&mut q.with);
                Expression::Except(q)
            }
            Expression::CreateTable(mut c) => {
                for col in &mut c.columns {
                    low(&mut col.name);
                }
                Expression::CreateTable(c)
            }
            Expression::AlterTable(mut a) => {
                for action in &mut a.actions {
                    if let AlterTableAction::AddColumn { column, .. } = action {
                        low(&mut column.name);
                    }
                }
                Expression::AlterTable(a)
            }
            Expression::Insert(mut i) => {
                i.columns.iter_mut().for_each(low);
                low_with(&mut i.with);
                Expression::Insert(i)
            }
            other => other,
        })
    })
}

fn low(i: &mut Identifier) {
    if !i.quoted && !i.name.starts_with('@') {
        i.name = i.name.to_lowercase();
    }
}

fn low_with(with: &mut Option<With>) {
    for cte in with.iter_mut().flat_map(|w| w.ctes.iter_mut()) {
        low(&mut cte.alias);
        cte.columns.iter_mut().for_each(low);
    }
}

/// The `WITH` slot of a query or an `INSERT`.
fn with_of(q: &mut Expression) -> Option<&mut Option<With>> {
    match q {
        Expression::Select(s) => Some(&mut s.with),
        Expression::Union(u) => Some(&mut u.with),
        Expression::Intersect(i) => Some(&mut i.with),
        Expression::Except(x) => Some(&mut x.with),
        Expression::Insert(i) => Some(&mut i.with),
        _ => None,
    }
}

/// `bigQueryAliasCommonTableExpressions`: a CTE's column list as aliases of its (first)
/// `SELECT`'s expressions (see the module docs).
pub(crate) fn cte_aliases(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    transform_all(e, &|mut n| {
        if let Some(Some(with)) = with_of(&mut n) {
            with.ctes.iter_mut().for_each(alias_cte);
        }
        Ok(n)
    })
}

fn alias_cte(cte: &mut Cte) {
    if cte.columns.is_empty() {
        return;
    }
    let Some(select) = super::statements::leftmost_select(&mut cte.this) else {
        return;
    };
    let columns = std::mem::take(&mut cte.columns);
    for (x, name) in select.expressions.iter_mut().zip(columns) {
        let this = match std::mem::replace(x, Expression::Null(polyglot_sql::expressions::Null)) {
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

/// `bigQueryConvertSelectListReferences`: `GROUP BY` / `ORDER BY` elements as select-list
/// ordinals (see the module docs).
pub(crate) fn select_list_references(
    e: Expression,
    _ctx: &TransformCtx,
) -> polyglot_sql::Result<Expression> {
    let d = Dialect::get(DialectType::TSQL);
    transform_all(e, &|n| match n {
        Expression::Select(mut s) => {
            if s.from.is_some() && (s.group_by.is_some() || s.order_by.is_some()) {
                let items = select_items(&s.expressions, &d)?;
                if let Some(g) = s.group_by.as_mut() {
                    for x in &mut g.expressions {
                        reference(x, &items, &d)?;
                    }
                }
                if let Some(o) = s.order_by.as_mut() {
                    for x in &mut o.expressions {
                        reference(&mut x.this, &items, &d)?;
                    }
                }
            }
            Ok(Expression::Select(s))
        }
        Expression::Union(mut u) => {
            set_operation_order(&mut u.left, u.order_by.as_mut(), &d)?;
            Ok(Expression::Union(u))
        }
        Expression::Intersect(mut u) => {
            set_operation_order(&mut u.left, u.order_by.as_mut(), &d)?;
            Ok(Expression::Intersect(u))
        }
        Expression::Except(mut u) => {
            set_operation_order(&mut u.left, u.order_by.as_mut(), &d)?;
            Ok(Expression::Except(u))
        }
        other => Ok(other),
    })
}

/// A set operation's `ORDER BY` against its first `SELECT`'s list.
fn set_operation_order(
    left: &mut Expression,
    order: Option<&mut OrderBy>,
    d: &Dialect,
) -> polyglot_sql::Result<()> {
    let Some(order) = order else { return Ok(()) };
    let Some(first) = super::statements::leftmost_select(left) else {
        return Ok(());
    };
    if first.from.is_none() {
        return Ok(());
    }
    let items = select_items(&first.expressions, d)?;
    for x in &mut order.expressions {
        reference(&mut x.this, &items, d)?;
    }
    Ok(())
}

/// Per select-list expression (its alias left out): its text and the text of every
/// expression in it.
type Item = (String, Vec<String>);

fn select_items(list: &[Expression], d: &Dialect) -> polyglot_sql::Result<Vec<Item>> {
    list.iter()
        .map(|x| {
            let x = match x {
                Expression::Alias(a) => &a.this,
                other => other,
            };
            let parts = RefCell::new(Vec::new());
            transform_all(x.clone(), &|n| {
                parts.borrow_mut().push(d.generate(&n)?);
                Ok(n)
            })?;
            Ok((d.generate(x)?, parts.into_inner()))
        })
        .collect()
}

/// `x` as the ordinal of the select-list expression it matches, unless it is a qualified
/// column or a number (an ordinal already).
fn reference(x: &mut Expression, items: &[Item], d: &Dialect) -> polyglot_sql::Result<()> {
    match x {
        Expression::Column(c) if c.table.is_some() => return Ok(()),
        Expression::Literal(l) if matches!(l.as_ref(), Literal::Number(_)) => return Ok(()),
        _ => {}
    }
    let text = d.generate(x)?;
    // A bare column only by an equal expression: in a larger one (`CONCAT(a, b)` for `a`) the
    // ordinal would group or order by something else.
    let column = matches!(x, Expression::Column(_));
    let at = items
        .iter()
        .position(|(whole, _)| *whole == text)
        .or_else(|| {
            let contains = |(_, parts): &Item| parts.contains(&text);
            (!column).then(|| items.iter().position(contains)).flatten()
        });
    if let Some(i) = at {
        *x = number(i as i64 + 1);
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Source side: the replacement rows

/// The BigQuery function, type and query rules (see the module docs).
pub(crate) fn rewrite(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let decimals = decimal_spellings(&ctx.statement);
    let seen = Cell::new(0usize);
    let renamed = q_aliases(&e)?;
    transform_all(e, &|n| {
        Ok(match n {
            Expression::IfFunc(f) => match f.false_value {
                Some(no) => template(
                    "CASE WHEN {0} THEN {1} ELSE {2} END",
                    vec![f.condition, f.true_value, no],
                ),
                None => template(
                    "CASE WHEN {0} THEN {1} END",
                    vec![f.condition, f.true_value],
                ),
            },
            Expression::Function(f) => function(*f),
            Expression::Length(u) => call("LENGTH", vec![u.this]),
            Expression::Year(u) => template("EXTRACT(YEAR from {0})", vec![u.this]),
            Expression::Month(u) => template("EXTRACT(MONTH from {0})", vec![u.this]),
            Expression::Day(u) => template("EXTRACT(DAY from {0})", vec![u.this]),
            Expression::Coalesce(v) => coalesce(*v),
            Expression::TryCast(mut c) | Expression::Cast(mut c) => {
                if matches!(
                    c.to,
                    DataType::Decimal {
                        precision: Some(_),
                        ..
                    }
                ) {
                    let i = seen.get();
                    seen.set(i + 1);
                    if decimals.get(i).copied().unwrap_or(false) {
                        c.to = named("float64");
                    }
                }
                cast(*c)
            }
            Expression::Add(op) => {
                let e = Expression::Add(op);
                if is_concatenation(&e) || has_concat_operand(&e) {
                    let Expression::Add(op) = e else {
                        unreachable!("an Add")
                    };
                    let mut args = Vec::new();
                    concat_operands(op.left, &mut args);
                    concat_operands(op.right, &mut args);
                    call("CONCAT", args)
                } else {
                    e
                }
            }
            Expression::Alias(mut a) => {
                if !a.alias.quoted && renamed.contains(&a.alias.name) {
                    a.alias.name = format!("val_{}", a.alias.name);
                } else if a.alias.quoted && a.alias_explicit_as && is_plain_name(&a.alias.name) {
                    // `AS "b"` → `AS b` (SqlRender's `as \" @a \"` row).
                    a.alias.quoted = false;
                }
                Expression::Alias(a)
            }
            Expression::Column(mut c) => {
                if !c.name.quoted && renamed.contains(&c.name.name) {
                    c.name.name = format!("val_{}", c.name.name);
                }
                Expression::Column(c)
            }
            Expression::Subquery(s) => values_table(*s),
            Expression::DataType(t) => Expression::DataType(bigquery_type(t, false)),
            Expression::CreateTable(mut c) => {
                for col in &mut c.columns {
                    column(col);
                }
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

fn named(name: &str) -> DataType {
    DataType::Custom {
        name: name.to_string(),
    }
}

/// `[A-Za-z_][A-Za-z0-9_]*`: a name BigQuery reads unquoted.
fn is_plain_name(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// For each `AS DECIMAL(` / `AS NUMERIC(` in the statement, in order: whether it is
/// `DECIMAL`. polyglot reads both as one type; SqlRender's `cast(@a as decimal(@b))` row is
/// for `DECIMAL` only. A cast's type is written after its operand, so the bottom-up pass meets
/// the casts in this order.
fn decimal_spellings(statement: &str) -> Vec<bool> {
    let tokens = tokenize_sql(statement);
    tokens
        .windows(3)
        .filter(|w| {
            !w[1].in_quotes
                && w[0].text.eq_ignore_ascii_case("as")
                && w[2].text == "("
                && ["decimal", "numeric", "dec"]
                    .iter()
                    .any(|t| w[1].text.eq_ignore_ascii_case(t))
        })
        .map(|w| !w[1].text.eq_ignore_ascii_case("numeric"))
        .collect()
}

/// The select-list aliases `qN` in `e` (SqlRender's `AS @(q[0-9]+)a` row).
fn q_aliases(e: &Expression) -> polyglot_sql::Result<Vec<String>> {
    let found = RefCell::new(Vec::new());
    transform_all(e.clone(), &|n| {
        if let Expression::Alias(a) = &n {
            let name = &a.alias.name;
            if !a.alias.quoted
                && name.len() > 1
                && name.starts_with('q')
                && name[1..].chars().all(|c| c.is_ascii_digit())
            {
                found.borrow_mut().push(name.clone());
            }
        }
        Ok(n)
    })?;
    Ok(found.into_inner())
}

fn function(f: Function) -> Expression {
    let name = f.name.to_ascii_uppercase();
    let a = &f.args;
    match (name.as_str(), a.len()) {
        ("STDEV", 1) => renamed(f, "STDDEV"),
        ("COUNT_BIG", 1) => renamed(f, "COUNT"),
        ("ISNULL", 2) => renamed(f, "IFNULL"),
        ("GETDATE", 0) => call("CURRENT_DATE", vec![]),
        ("NEWID", 0) => call("GENERATE_UUID", vec![]),
        ("HASHBYTES", 2) if string_value(&a[0]).is_some_and(|s| s.eq_ignore_ascii_case("MD5")) => {
            call("md5", vec![a[1].clone()])
        }
        ("CHARINDEX", 2) => call("STRPOS", vec![a[1].clone(), a[0].clone()]),
        ("LEFT", 2) => template("SUBSTR({0},0,{1})", f.args),
        ("RIGHT", 2) => {
            let simple = matches!(
                a[1],
                Expression::Literal(_) | Expression::Column(_) | Expression::Parameter(_)
            );
            if simple {
                template("SUBSTR({0},-{1})", f.args)
            } else {
                template("SUBSTR({0},-({1}))", f.args)
            }
        }
        ("DATEFROMPARTS", 3) => renamed(f, "DATE"),
        ("EOMONTH", 1) => template(
            "DATE_SUB(DATE_TRUNC(DATE_ADD({0}, INTERVAL 1 MONTH), MONTH), INTERVAL 1 DAY)",
            f.args,
        ),
        ("ISNUMERIC", 1) => template(
            "CASE WHEN SAFE_CAST({0} AS FLOAT64) IS NULL THEN 0 ELSE 1 END",
            f.args,
        ),
        ("DATE", 1) => date_cast(a[0].clone()),
        ("CONCAT", _) => concat_call(f),
        ("CONVERT", 3) if is_varbinary(&a[0]) && is_number(&a[2], "1") => {
            template("safe_cast(concat('0x', {0}) as int64)", vec![a[1].clone()])
        }
        // `date_guard` leaves only the date parts SqlRender's rules translate.
        ("DATEADD", 3) => match part_word(&a[0]) {
            Some(word) => date_add(&word, a[1].clone(), a[2].clone()),
            None => Expression::Function(Box::new(f)),
        },
        ("DATEDIFF", 3) => match part_word(&a[0]) {
            Some(word) => date_diff(&word, a[1].clone(), a[2].clone()),
            None => Expression::Function(Box::new(f)),
        },
        ("DATE_PART", 2) => match part_word(&a[0]).as_deref() {
            Some("year") => template("EXTRACT(YEAR FROM {0})", vec![a[1].clone()]),
            Some("month") => template("EXTRACT(MONTH FROM {0})", vec![a[1].clone()]),
            Some("day") => template("EXTRACT(DAY FROM {0})", vec![a[1].clone()]),
            _ => Expression::Function(Box::new(f)),
        },
        _ => Expression::Function(Box::new(f)),
    }
}

/// SqlRender's `CONCAT(CONCAT(@a, @b), @c)`, `CONCAT(@a, CONCAT(@b, @c))` and
/// `CONCAT(CONCAT(@a, @b, @c))` rows: a `CONCAT` first or last among the arguments is merged.
fn concat_call(mut f: Function) -> Expression {
    let nested = |i: usize, x: &Expression| (i == 0 || i + 1 == f.args.len()) && is_concat_call(x);
    if !f.args.iter().enumerate().any(|(i, x)| nested(i, x)) {
        // Nothing to merge: the call stays as written (lower case, like the rest of the input).
        return Expression::Function(Box::new(f));
    }
    let last = f.args.len().saturating_sub(1);
    let mut out = Vec::new();
    for (i, x) in std::mem::take(&mut f.args).into_iter().enumerate() {
        match x {
            Expression::Function(g)
                if (i == 0 || i == last) && g.name.eq_ignore_ascii_case("CONCAT") =>
            {
                out.extend(g.args)
            }
            other => out.push(other),
        }
    }
    call("CONCAT", out)
}

fn is_varbinary(e: &Expression) -> bool {
    match e {
        Expression::DataType(DataType::VarBinary { .. }) => true,
        Expression::DataType(DataType::Custom { name }) => name.eq_ignore_ascii_case("VARBINARY"),
        _ => false,
    }
}

fn is_number(e: &Expression, n: &str) -> bool {
    matches!(e, Expression::Literal(l) if matches!(l.as_ref(), Literal::Number(v) if v == n))
}

/// A date part argument as written, in lower case (`date_guard` leaves it a `Var`).
fn part_word(e: &Expression) -> Option<String> {
    match e {
        Expression::Var(v) => Some(v.this.to_ascii_lowercase()),
        _ => None,
    }
}

/// SqlRender's `CAST(x AS DATE)` text (see the module docs).
fn date_cast(x: Expression) -> Expression {
    template(DATE_CAST, vec![x])
}

/// `n.0` → `n` (SqlRender's `INTERVAL @(-?[0-9]+)a.0` row).
fn whole_number(e: Expression) -> Expression {
    if let Expression::Literal(l) = &e {
        if let Literal::Number(v) = l.as_ref() {
            if let Some(i) = v.strip_suffix(".0") {
                if !i.is_empty() && i.chars().all(|c| c.is_ascii_digit()) {
                    return number(i.parse().unwrap_or_default());
                }
            }
        }
    }
    e
}

/// `DATEADD(part, n, d)` by SqlRender's bigquery rows.
fn date_add(word: &str, n: Expression, d: Expression) -> Expression {
    let n = whole_number(n);
    let to_datetime = |unit: &str| {
        template(
            &format!("DATETIME_ADD(CAST({{0}} AS DATETIME), INTERVAL {{1}} {unit})"),
            vec![d.clone(), n.clone()],
        )
    };
    match word {
        "d" | "dd" | "day" => template(
            "DATE_ADD({0}, INTERVAL {1} DAY)",
            vec![date_cast(d.clone()), n.clone()],
        ),
        "m" | "mm" | "month" => template(
            "DATE_ADD({0}, INTERVAL {1} MONTH)",
            vec![date_cast(d.clone()), n.clone()],
        ),
        "yy" | "yyyy" | "year" => template(
            "DATE_ADD({0}, INTERVAL {1} YEAR)",
            vec![d.clone(), n.clone()],
        ),
        "hour" => to_datetime("HOUR"),
        "minute" => to_datetime("MINUTE"),
        "second" => to_datetime("SECOND"),
        _ => unreachable!("date_guard keeps only SqlRender's date parts: {word}"),
    }
}

/// `DATEDIFF(part, s, e)` by SqlRender's bigquery rows.
fn date_diff(word: &str, s: Expression, e: Expression) -> Expression {
    let dates = || vec![date_cast(e.clone()), date_cast(s.clone())];
    let times = |unit: &str| {
        template(
            &format!(
                "DATETIME_DIFF(DATETIME_TRUNC(CAST({{0}} AS DATETIME), {unit}), \
                 DATETIME_TRUNC(CAST({{1}} AS DATETIME), {unit}), {unit})"
            ),
            vec![e.clone(), s.clone()],
        )
    };
    match word {
        "d" | "dd" | "day" => template("DATE_DIFF({0}, {1}, DAY)", dates()),
        "yy" | "yyyy" | "year" => {
            template("(EXTRACT(YEAR from {0}) - EXTRACT(YEAR from {1}))", dates())
        }
        "m" | "mm" | "month" => template(
            "((12 * EXTRACT(YEAR FROM {0}) + EXTRACT(MONTH FROM {0})) - (12 * EXTRACT(YEAR FROM \
             {1}) + EXTRACT(MONTH FROM {1})) + IF(EXTRACT(DAY FROM {0}) >= EXTRACT(DAY FROM \
             {1}), 0, -1))",
            dates(),
        ),
        "hour" => times("HOUR"),
        "minute" => times("MINUTE"),
        "second" => times("SECOND"),
        _ => unreachable!("date_guard keeps only SqlRender's date parts: {word}"),
    }
}

/// A whole number written as digits.
fn is_integer(e: &Expression) -> bool {
    matches!(e, Expression::Literal(l)
        if matches!(l.as_ref(), Literal::Number(v) if !v.is_empty() && v.chars().all(|c| c.is_ascii_digit())))
}

/// SqlRender's `coalesce(@([0-9]+)a, @b)` and `coalesce(@a, @([0-9]+)b)` rows (two
/// arguments, one a whole number).
fn coalesce(v: VarArgFunc) -> Expression {
    if v.expressions.len() == 2 {
        if is_integer(&v.expressions[0]) {
            return template("coalesce({0}, cast({1} as int64))", v.expressions);
        }
        if is_integer(&v.expressions[1]) {
            return template("coalesce(cast({0} as int64), {1})", v.expressions);
        }
    }
    Expression::Coalesce(Box::new(v))
}

/// A cast by SqlRender's bigquery rows (see the module docs); `TRY_CAST` is a plain cast.
fn cast(mut c: Cast) -> Expression {
    let is_mod = |e: &Expression| match e {
        Expression::Mod(_) => true,
        Expression::Paren(p) => matches!(p.this, Expression::Mod(_)),
        _ => false,
    };
    if matches!(c.to, DataType::Int { .. }) && is_mod(&c.this) {
        let inner = match c.this {
            Expression::Paren(p) => p.this,
            other => other,
        };
        let Expression::Mod(op) = inner else {
            unreachable!("checked by is_mod")
        };
        return template("CAST(MOD({0}, {1}) AS INT64)", vec![op.left, op.right]);
    }
    if c.to == DataType::Date {
        let concat =
            matches!(&c.this, Expression::Function(f) if f.name.eq_ignore_ascii_case("CONCAT"));
        return if concat {
            template("parse_date('%Y%m%d', {0})", vec![c.this])
        } else {
            date_cast(c.this)
        };
    }
    c.to = bigquery_type(c.to, true);
    Expression::Cast(Box::new(c))
}

/// A type by SqlRender's bigquery rows: in a cast (`in_cast`) its `cast(@a as int)` rows write
/// lower case, elsewhere its type rows upper case. Other types are left to polyglot.
fn bigquery_type(t: DataType, in_cast: bool) -> DataType {
    let int64 = if in_cast { "int64" } else { "INT64" };
    let float64 = if in_cast { "float64" } else { "FLOAT64" };
    let name = match &t {
        DataType::Int { .. } | DataType::BigInt { .. } => int64,
        DataType::Float {
            real_spelling: false,
            ..
        } => float64,
        DataType::Double { .. } => "FLOAT64",
        DataType::VarChar { .. }
        | DataType::Char { .. }
        | DataType::Text
        | DataType::TextWithLength { .. }
        | DataType::String { .. } => "STRING",
        ty if super::types::is_varchar_max(ty) => "STRING",
        DataType::Custom { name } => {
            let word: String = name
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect::<String>()
                .to_ascii_uppercase();
            match word.as_str() {
                "DATETIME2" => "datetime",
                "NVARCHAR" | "NCHAR" | "NTEXT" | "TEXT" | "VARCHAR" | "CHAR" => "STRING",
                _ => return t,
            }
        }
        _ => return t,
    };
    named(name)
}

/// A column definition by SqlRender's bigquery rows: its type, no `NULL`, no `DEFAULT` of a
/// whole number or of the current date.
fn column(col: &mut ColumnDef) {
    col.data_type = bigquery_type(std::mem::replace(&mut col.data_type, DataType::Date), false);
    if col.nullable == Some(true) {
        col.nullable = None;
    }
    col.constraints
        .retain(|c| !matches!(c, ColumnConstraint::Null));
    col.constraint_order
        .retain(|c| !matches!(c, ConstraintType::Null));
    let dropped = |e: &Expression| {
        is_integer(e)
            || matches!(e, Expression::Function(f)
                if f.args.is_empty()
                    && ["GETDATE", "CURRENT_DATE"].iter().any(|n| f.name.eq_ignore_ascii_case(n)))
            || matches!(e, Expression::CurrentDate(_))
    };
    if col.default.as_ref().is_some_and(dropped) {
        col.default = None;
    }
    col.constraints
        .retain(|c| !matches!(c, ColumnConstraint::Default(e) if dropped(e)));
    if col.default.is_none()
        && !col
            .constraints
            .iter()
            .any(|c| matches!(c, ColumnConstraint::Default(_)))
    {
        col.constraint_order
            .retain(|c| !matches!(c, ConstraintType::Default));
    }
}

fn is_concat_call(e: &Expression) -> bool {
    matches!(e, Expression::Function(f) if f.name.eq_ignore_ascii_case("CONCAT"))
}

/// Whether `e` is a `+` with a `CONCAT(…)` operand (SqlRender's `CONCAT(@a) + @b` rows).
fn has_concat_operand(e: &Expression) -> bool {
    matches!(e, Expression::Add(op) if is_concat_call(&op.left) || is_concat_call(&op.right))
}

/// The operands of a concatenation, a `CONCAT` among them spread into its arguments.
fn concat_operands(e: Expression, out: &mut Vec<Expression>) {
    match e {
        Expression::Function(f) if f.name.eq_ignore_ascii_case("CONCAT") => out.extend(f.args),
        Expression::Paren(p) if is_concat_call(&p.this) => {
            crate::stack::grow(|| concat_operands(p.this, out))
        }
        other => out.push(other),
    }
}

/// SqlRender's `FROM (VALUES @a) AS drvd(@b)` rows: the values as a `UNION ALL` behind a row
/// of `NULL`s that names the columns and is skipped.
fn values_table(s: Subquery) -> Expression {
    let is_drvd = s
        .alias
        .as_ref()
        .is_some_and(|a| a.name.eq_ignore_ascii_case("drvd"));
    let rows = match &s.this {
        Expression::Values(v) if is_drvd && !s.column_aliases.is_empty() => v.expressions.clone(),
        _ => return Expression::Subquery(Box::new(s)),
    };
    let names = s
        .column_aliases
        .iter()
        .map(|c| format!("NULL AS {}", c.name))
        .collect::<Vec<_>>()
        .join(", ");
    let mut text = format!("SELECT {names}");
    let mut args = Vec::new();
    for row in rows {
        let mut slots = Vec::new();
        for x in row.expressions {
            slots.push(format!("{{{}}}", args.len()));
            args.push(x);
        }
        text.push_str(&format!(" UNION ALL SELECT {}", slots.join(", ")));
    }
    text.push_str(" LIMIT 999999 OFFSET 1");
    let mut s = s;
    s.this = template(&text, args);
    s.alias = Some(Identifier::new("values_table"));
    s.column_aliases.clear();
    Expression::Subquery(Box::new(s))
}

// ---------------------------------------------------------------------------------------------
// Target side

/// Target side, before the statement pass: each [`template`] as its text; no alias polyglot's
/// T-SQL pass gives an unnamed expression of a CTE or derived table (`SELECT 2 AS \`2\``).
pub(crate) fn spelling(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let d = writer(ctx)?;
    transform_all(e, &|n| match n {
        Expression::Function(f) if f.name.starts_with(TEMPLATE) => Ok(Expression::Raw(Raw {
            sql: template_text(&f.name[TEMPLATE.len()..], &f.args, &d)?,
        })),
        // A [`call`]: its name as written.
        Expression::Function(f)
            if f.source_dialect == Some(DialectType::BigQuery) && !f.name.starts_with("ohdsi") =>
        {
            let slots = (0..f.args.len())
                .map(|i| format!("{{{i}}}"))
                .collect::<Vec<_>>()
                .join(", ");
            // SqlRender lower-cases the `DISTINCT` it keeps (`COUNT(distinct a)`).
            let distinct = if f.distinct { "distinct " } else { "" };
            Ok(Expression::Raw(Raw {
                sql: template_text(&format!("{}({distinct}{slots})", f.name), &f.args, &d)?,
            }))
        }
        Expression::Alias(a) if is_output_name(&a) => Ok(a.this),
        other => Ok(other),
    })
}

/// `x AS [x]` as polyglot's T-SQL pass names an unnamed literal or column.
fn is_output_name(a: &Alias) -> bool {
    if !a.alias.quoted || a.alias_explicit_as || !a.column_aliases.is_empty() {
        return false;
    }
    match &a.this {
        Expression::Literal(l) => match l.as_ref() {
            Literal::Number(n) | Literal::String(n) => *n == a.alias.name,
            _ => false,
        },
        Expression::Column(c) => !c.name.quoted && c.name.name == a.alias.name,
        _ => false,
    }
}

/// Last target pass: the statement-level rules (see the module docs). A statement SqlRender
/// writes in a shape polyglot has no node for becomes a `Command` printed from the translated
/// nodes by the write dialect's generator.
pub(crate) fn statements(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let d = writer(ctx)?;
    match e {
        Expression::CreateTable(mut ct) => {
            let temp = remove_property(&mut ct, EMULATED_TEMP);
            if !temp && ct.as_select.is_none() {
                return Ok(Expression::CreateTable(ct));
            }
            let name = table_name(&ct.name, &d)?;
            let mut out = String::new();
            if temp && !ct.if_not_exists {
                if let Some(drop) = drop_if_exists(&name, ctx) {
                    out.push_str(&drop);
                    out.push_str(";\n");
                }
            }
            match ct.as_select.take() {
                Some(query) => out.push_str(&create_table_as(&name, &query, &d)?),
                None => {
                    let text = d.generate(&Expression::CreateTable(ct))?;
                    out.push_str(&spell_create(&text));
                }
            }
            command(out)
        }
        Expression::CreateIndex(_) | Expression::DropIndex(_) => command(NO_INDEXES.to_string()),
        Expression::Analyze(_) => command(NO_STATISTICS.to_string()),
        Expression::Truncate(t) => command(format!(
            "DELETE FROM {} WHERE True",
            table_name(&t.table, &d)?
        )),
        Expression::DropTable(dt) if dt.object_id_args.is_some() && dt.if_exists => {
            let names = dt
                .names
                .iter()
                .map(|t| table_name(t, &d))
                .collect::<polyglot_sql::Result<Vec<_>>>()?;
            command(format!("DROP TABLE IF EXISTS {}", names.join(", ")))
        }
        other => Ok(other),
    }
}

/// `create table …` as SqlRender's temp-table row writes it (`CREATE TABLE …`).
fn spell_create(text: &str) -> String {
    match text.strip_prefix("create table ") {
        Some(rest) => format!("CREATE TABLE {rest}"),
        None => text.to_string(),
    }
}

/// `CREATE TABLE t AS …` for a `SELECT … INTO t`, in the layout of SqlRender's rows.
fn create_table_as(name: &str, query: &Expression, d: &Dialect) -> polyglot_sql::Result<String> {
    let full = d.generate(query)?;
    let plain = || Ok(format!("CREATE TABLE {name} AS {full}"));
    let mut bare = query.clone();
    let has_with = with_of(&mut bare).is_some_and(|w| w.take().is_some());
    let body = d.generate(&bare)?;
    let Some(ctes) = full.strip_suffix(&body) else {
        return plain();
    };
    let Some(first) = super::statements::leftmost_select(&mut bare) else {
        return plain();
    };
    let mut head = Select::new();
    head.expressions = first.expressions.clone();
    head.distinct = first.distinct;
    head.top = first.top.clone();
    let head = d.generate(&Expression::Select(Box::new(head)))?;
    let (Some(items), Some(rest)) = (head.strip_prefix("select "), body.strip_prefix(&head)) else {
        return plain();
    };
    if rest.is_empty() && !has_with {
        return Ok(format!("CREATE TABLE {name}\nAS\nSELECT\n{items}"));
    }
    Ok(match rest.strip_prefix(" from ") {
        Some(from) if has_with => {
            let ctes = match ctes.strip_prefix("with ") {
                Some(rest) => format!("WITH {rest}"),
                None => ctes.to_string(),
            };
            format!("CREATE TABLE {name} AS {ctes}SELECT {items} FROM {from}")
        }
        Some(from) => format!("CREATE TABLE {name} AS\nSELECT\n{items}\nFROM\n{from}"),
        None => return plain(),
    })
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::tr;
    use crate::dialect::TargetDialect;

    fn bq(sql: &str) -> String {
        tr(sql, TargetDialect::BigQuery)
    }

    /// SqlRender 1.20.0: every unquoted identifier and keyword in lower case; string literals
    /// and quoted names keep every byte.
    #[test]
    fn bigquery_lowercase_skips_literals() {
        assert_eq!(
            bq("SELECT 'ABC' AS X FROM T WHERE c = 'Mixed';"),
            "select 'ABC' as x from t where c = 'Mixed';"
        );
        // SqlRender keeps `[Other Col]` as written, which BigQuery rejects.
        assert_eq!(
            bq("SELECT \"MyCol\", [Other Col], 'It''s' AS Q FROM Sch.MyTable WHERE Name LIKE 'A%B';"),
            "select `MyCol`, `Other Col`, CONCAT('It','\\047','s') as q from sch.mytable \
             where name like 'A%B';"
        );
        assert_eq!(
            bq("SELECT X.Y, 'Mixed Case String' FROM \"MixedCaseTableName.T\" WHERE x.z = @camelCaseVar GROUP BY X.Y"),
            "select x.y, 'Mixed Case String' from `MixedCaseTableName.T` where x.z = \
             @camelCaseVar group by x.y"
        );
    }

    /// SqlRender 1.20.0 (up to its spacing): a `GROUP BY` / `ORDER BY` expression that is not a
    /// qualified column becomes the ordinal of the select-list expression holding it, also with a
    /// nested function, a `CASE` or a window function.
    #[test]
    fn bigquery_group_by_select_reference() {
        assert_eq!(
            bq("SELECT f(A), COUNT(*) FROM T GROUP BY f(A);"),
            "select f(a), count(*) from t group by 1;"
        );
        assert_eq!(
            bq("SELECT ABS(ROUND(a, 2)), COUNT(*) FROM t GROUP BY ABS(ROUND(a, 2)) ORDER BY ABS(ROUND(a, 2));"),
            "select abs(round(a, 2)), count(*) from t group by 1 order by 1;"
        );
        assert_eq!(
            bq("SELECT CASE WHEN a > 1 THEN 'x' ELSE 'y' END AS k, COUNT(*) FROM t GROUP BY CASE WHEN a > 1 THEN 'x' ELSE 'y' END;"),
            "select case when a > 1 then 'x' else 'y' end as k, count(*) from t group by 1;"
        );
        assert_eq!(
            bq("SELECT a, ROW_NUMBER() OVER (PARTITION BY b ORDER BY c) AS rn FROM t ORDER BY ROW_NUMBER() OVER (PARTITION BY b ORDER BY c);"),
            "select a, row_number() over (partition by b order by c) as rn from t order by 2;"
        );
        assert_eq!(
            bq("SELECT a + b AS s, COUNT(*) AS n FROM t GROUP BY a + b HAVING COUNT(*) > 1 ORDER BY COUNT(*) DESC;"),
            "select a + b as s, count(*) as n from t group by 1 having count(*) > 1 order by 2 desc;"
        );
        assert_eq!(
            bq("SELECT t.a, f(t.b) FROM t GROUP BY t.a, f(t.b) ORDER BY t.a, f(t.b) DESC;"),
            "select t.a, f(t.b) from t group by t.a, 2 order by t.a, 2 desc;"
        );
        assert_eq!(
            bq("SELECT x FROM (SELECT f(a) AS x FROM t GROUP BY f(a)) q ORDER BY x;"),
            "select x from (select f(a) as x from t group by 1) as q order by 1;"
        );
        assert_eq!(
            bq("select 100, sum(x), cast(a+b as string) from t group by a+b;"),
            "select 100, sum(x), cast(a + b as STRING) from t group by 3;"
        );
        // SqlRender writes `GROUP BY 1, 1` here (`a` is in `f(a)`), which leaves `a` ungrouped.
        assert_eq!(
            bq("select f(a), a, count(*) from t group by f(a), a;"),
            "select f(a), a, count(*) from t group by 1, 2;"
        );
        // SqlRender writes `GROUP BY 1, 1` and `ORDER BY 2, 3`: by `concat(a, b)` (one group for
        // `'ab', 'c'` and `'a', 'bc'`) and by the label, not by `vocabulary_id`.
        assert_eq!(
            bq("select concat(a, b), count(*) from t group by a, b;"),
            "select concat(a, b), count(*) from t group by a, b;"
        );
        assert_eq!(
            bq("SELECT TOP 4 concept_id, vocabulary_id + ': ' + concept_name AS label FROM c ORDER BY vocabulary_id, concept_id;"),
            "select concept_id, CONCAT(vocabulary_id, ': ', concept_name) as label from c order by vocabulary_id, 1 limit 4;"
        );
    }

    /// SqlRender 1.20.0 (up to its spacing): a renamed aggregate keeps its `DISTINCT`.
    #[test]
    fn bigquery_renamed_aggregates_keep_distinct() {
        assert_eq!(
            bq("SELECT COUNT_BIG(DISTINCT person_id) FROM t;"),
            "select COUNT(distinct person_id) from t;"
        );
        assert_eq!(
            bq("SELECT STDEV(DISTINCT x) FROM t;"),
            "select STDDEV(distinct x) from t;"
        );
        assert_eq!(
            bq("SELECT COUNT_BIG(person_id), STDEV(x) FROM t;"),
            "select COUNT(person_id), STDDEV(x) from t;"
        );
    }

    /// With temp emulation schema `tmp` SqlRender writes `tmp.abcdefghtmp.abcdefghg` for `##g`,
    /// which BigQuery reads as `project.dataset.table`; the schema is written once.
    #[test]
    fn bigquery_global_temp_with_schema() {
        let opts = crate::TranslateOptions {
            temp_emulation_schema: Some("tmp".into()),
            session_id: Some("abcdefgh".into()),
        };
        let with_schema = |sql: &str| {
            crate::translate::translate_any_target(sql, TargetDialect::BigQuery, &opts).unwrap()
        };
        assert_eq!(
            with_schema("CREATE TABLE ##g (a INT);"),
            "DROP TABLE IF EXISTS tmp.abcdefghabcdefghg;\n\
             CREATE TABLE tmp.abcdefghabcdefghg (a INT64);"
        );
        assert_eq!(
            with_schema("SELECT #t.a FROM #t;"),
            "select abcdefght.a from tmp.abcdefght;"
        );
    }

    /// SqlRender 1.20.0 (up to its spacing): a CTE's column list becomes aliases of its first
    /// `SELECT`'s expressions.
    #[test]
    fn bigquery_cte_alias() {
        assert_eq!(
            bq("WITH cte (x, y) AS (SELECT a, b FROM t) SELECT x, y FROM cte;"),
            "with cte as (select a as x, b as y from t) select x, y from cte;"
        );
        assert_eq!(
            bq("WITH cte (x, y) AS (SELECT a AS p, b q FROM t) SELECT x, y FROM cte;"),
            "with cte as (select a as x, b as y from t) select x, y from cte;"
        );
        assert_eq!(
            bq("WITH c1 AS (SELECT 1 AS a), cte (x, y) AS (SELECT a, a + 1 FROM c1) SELECT x FROM cte;"),
            "with c1 as (select 1 as a), cte as (select a as x, a + 1 as y from c1) select x from cte;"
        );
        assert_eq!(
            bq("WITH cte (x) AS (SELECT 1 UNION ALL SELECT 2) SELECT x FROM cte;"),
            "with cte as (select 1 as x union all select 2) select x from cte;"
        );
        assert_eq!(
            bq("WITH cte (x, y) AS (SELECT DISTINCT a, b FROM t) SELECT x FROM cte;"),
            "with cte as (select distinct a as x, b as y from t) select x from cte;"
        );
        // Also in a `SELECT … INTO` (SqlRender: `CREATE TABLE test AS WITH data as (select 1
        // as a,2 as b union all select 3, 4) SELECT a,b FROM data;`).
        assert_eq!(
            bq("WITH data (a,b) AS (SELECT 1, 2 UNION ALL SELECT 3, 4) SELECT a,b INTO test FROM data;"),
            "CREATE TABLE test AS WITH data as (select 1 as a, 2 as b union all select 3, 4) \
             SELECT a, b FROM data;"
        );
        // A `*` takes the alias too (SqlRender: `with c as (select * as x from t) …`), which
        // BigQuery rejects; the list is not dropped, `x` would bind to `t`'s own `x`.
        assert_eq!(
            bq("WITH C (X) AS (SELECT * FROM T) SELECT X FROM C;"),
            "with c as (select * as x from t) select x from c;"
        );
    }
}
