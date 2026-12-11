//! Spark (Databricks). SqlRender writes Spark SQL by text replacement: its spark rows of
//! `replacementPatterns.csv`, after `BigQuerySparkTranslate.translateSpark` (a column-list
//! `CREATE TABLE` as a `SELECT … INTO … WHERE 1 = 0`) and before
//! `StringUtils.replaceWithConcat` (a literal holding a quote as a `CONCAT`, see
//! `concat::replace_with_concat`). The rules below are those, applied to the parse tree.
//!
//! **Temp tables** are emulated (`TempStrategy::Emulated`, see `temp_tables`): `#name` →
//! `<schema>.<session id>name`, and `CREATE TABLE #t` first drops a leftover table
//! (`DROP TABLE IF EXISTS`, [`statements`]). A global temp name (`##t`) is emulated the same
//! way, each `#` becoming the session id (`<schema>.<session id><session id>t`), as SqlRender
//! writes it; with a temp emulation schema SqlRender repeats the schema too
//! (`<schema>.<session id><schema>.<session id>t`), which Spark reads as a catalog, so the
//! schema is written once.
//!
//! **Functions and types** ([`rewrite`], source side), as SqlRender writes them:
//!
//! | T-SQL | Spark |
//! |---|---|
//! | `DATEADD(d\|dd, n, x)`, `DATEADD(m\|mm, …)`, `DATEADD(yy\|yyyy, …)` | `DATEADD(day, n, x)`, `DATEADD(month, …)`, `DATEADD(year, …)`; other date parts as written |
//! | `DATEADD(part, n.0, x)` | `DATEADD(part, n, x)` |
//! | `DATEADD(part, n, <name>_date)` (an unqualified column) | `CAST(DATEADD(part, n, <name>_date) AS DATE)` |
//! | `DATEDIFF(d\|dd, s, e)` | `datediff(day, s, e)`; other date parts as written |
//! | `DATEPART(part, d)` | `DATE_PART('part', d)` for the parts Spark reads as T-SQL does (see `date_guard`) |
//! | `CONVERT(DATE, a)` | `TO_DATE(a, 'yyyy-MM-dd')` |
//! | `CONVERT(VARCHAR, d, 112)` | `d` |
//! | `CAST(a AS DATE)` (also `TRY_CAST`) | `IF(try_cast(a AS DATE) IS NULL, to_date(cast(a AS STRING), 'yyyyMMdd'), try_cast(a AS DATE))` ([`spelling`]) |
//! | `TRY_CAST(a AS t)` | `CAST(a AS t)` |
//! | `CAST(a AS VARCHAR(n)) + b`, `b + CAST(a AS VARCHAR(n))` | `SUBSTRING(CAST(a AS string), 0, n) \|\| b`, … (not next to a string literal) |
//! | `CAST(a AS VARCHAR) + b` | `CAST(a AS string) \|\| b` |
//! | `ROUND(a, b)` | `ROUND(CAST(a AS DOUBLE), b)` |
//! | `GETDATE()` | `CURRENT_DATE` |
//! | `DATEFROMPARTS(y, m, d)` | `to_date(cast(y as string) \|\| '-' \|\| cast(m as string) \|\| '-' \|\| cast(d as string))` |
//! | `DATETIMEFROMPARTS(y, m, d, h, mi, s, ms)` | `to_timestamp(…)` of the same with ` h:mi:s.ms` |
//! | `EOMONTH(d)` | `last_day(d)` |
//! | `IIF(c, a, b)` | `CASE WHEN c THEN a ELSE b END` |
//! | `ISNUMERIC(a)` | `CASE WHEN CAST(a AS DOUBLE) IS NOT NULL THEN 1 ELSE 0 END` |
//! | `STDEV` / `VAR` / `LEN` / `COUNT_BIG` / `ISNULL` / `NEWID()` | `STDDEV` / `VARIANCE` / `LENGTH` / `COUNT` / `COALESCE` / `UUID()` |
//! | `LOG(a)` / `LOG(a, b)` / `LOG10(a)` | `LN(a)` / `LOG(b, a)` / `LOG(10, a)` |
//! | `SQUARE(a)` | `((a)*(a))` |
//! | `CHARINDEX(a, b)` | `INSTR(b, a)` |
//! | `HASHBYTES('MD5', a)` | `MD5(a)` |
//! | `CONVERT(VARBINARY, CONCAT('0x', a), 1)` | `CAST(CONCAT('x', a) AS BIT(32))` |
//! | `a + b` (strings) | `a \|\| b` (`concat`) |
//! | `a.dbo.t` | `a.t` |
//! | `DATETIME`, `DATETIME2` / `VARCHAR[(n)]`, `VARCHAR(MAX)` / `FLOAT` | `TIMESTAMP` / `STRING` / `DOUBLE` |
//! | a string literal selected as a column of a CTE | `CAST('…' AS STRING)` |
//! | `SELECT … FROM (a) x, (b) y` | `SELECT … FROM (a) x CROSS JOIN (b) y` |
//!
//! `NVARCHAR[(n)]`, `NCHAR(n)`, `TEXT` and `NTEXT` become `STRING` too, beyond SqlRender (it
//! keeps them, and Spark has none of them).
//!
//! **Statements** ([`statements`], target side, last), each in SqlRender's layout:
//! - `CREATE TABLE t (a INT, b DATE)` → `CREATE TABLE t\nUSING DELTA\nAS\nSELECT\nCAST(NULL AS
//!   int) AS a,\n\tIF(try_cast(NULL AS DATE) …) AS b WHERE 1 = 0` (SqlRender's
//!   `sparkCreateTable`: the column's type in lower case, as SqlRender lowercases the column
//!   list before its type rules; column constraints and defaults are dropped).
//! - `[WITH …] SELECT … INTO t FROM …` → `CREATE TABLE t\nUSING DELTA\nAS\nSELECT\n…\nFROM\n…`;
//!   with a `WITH`, each CTE first becomes a temporary view (`DROP VIEW IF EXISTS c; CREATE
//!   TEMPORARY VIEW c AS (…);`) and the query is parenthesised. A CTE's column list stays on its
//!   view (SqlRender drops it, which breaks every reference to those columns).
//! - `CREATE TABLE #t …` → `DROP TABLE IF EXISTS <emulated name>;\n` first.
//! - `--HINT DISTRIBUTE_ON_KEY(k)` before such a `CREATE TABLE` → `;\nOPTIMIZE t ZORDER BY k`
//!   after it (with a `WITH`, the CTEs then stay in the query, as SqlRender writes it).
//! - `CREATE INDEX …` and `DROP INDEX …` → `-- spark does not support indexes`; `CREATE
//!   CLUSTERED INDEX …` → nothing; `CREATE UNIQUE CLUSTERED INDEX i ON t (c)` → `ALTER TABLE t
//!   ADD CONSTRAINT i UNIQUE (c)`.
//! - `UPDATE STATISTICS t` → `ANALYZE TABLE t COMPUTE STATISTICS`.
//! - `ALTER TABLE t ADD a INT, b INT` → `ALTER TABLE t ADD COLUMNS (a INT, b INT)`; `ALTER
//!   TABLE t ADD a INT DEFAULT x` → the column, Delta's column-defaults feature, then the
//!   default, as three statements.
//!
//! SqlRender's statement patterns end in `;`, so it leaves an unterminated `SELECT … INTO`,
//! `CREATE TABLE`, `CREATE INDEX`, `UPDATE STATISTICS` or `ALTER TABLE … ADD … DEFAULT` as
//! written, which Spark rejects; here they get the same translation as terminated ones.

use super::build::{
    cast, named_type, number, paren, pin_to_target, string, string_value, target_func, verbatim,
};
use super::concat::{concatenation, is_concatenation};
use super::functions::case;
use super::hints::{distribution, Distribution};
use super::shared::{command, remove_property, table_name, writer};
use super::temp_tables::{drop_if_exists, EMULATED_TEMP};
use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use polyglot_sql::expressions::{
    Alias, AlterTable, AlterTableAction, BinaryOp, Cast, ColumnConstraint, ConstraintType,
    CreateTable, Cte, DataType, Function, IsNull, Join, JoinKind, Literal, Raw, Select, Var, With,
};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{Dialect, Expression};

const SPARK: TargetDialect = TargetDialect::Spark;

/// What SqlRender writes for `CREATE INDEX` and `DROP INDEX`.
const NO_INDEXES: &str = "-- spark does not support indexes";

/// The `CLUSTERED` modifier of a `CREATE INDEX` (kept for spark by `statements::rewrite`).
const CLUSTERED: &str = "CLUSTERED";

// ---------------------------------------------------------------------------------------------
// Source side

/// The Spark function, type and query rules (see the module docs).
pub(crate) fn rewrite(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    // First, while the casts still have their written type: SqlRender's
    // `CAST(@a AS varchar(@b)) +` rows.
    let e = concat_casts(e)?;
    transform_all(e, &|n| {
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
            Expression::TryCast(mut c) | Expression::Cast(mut c) => {
                spark_type(&mut c.to);
                pin(&mut c);
                Expression::Cast(c)
            }
            Expression::DataType(mut t) => {
                spark_type(&mut t);
                Expression::DataType(t)
            }
            Expression::CreateTable(mut c) => {
                for col in &mut c.columns {
                    spark_type(&mut col.data_type);
                }
                Expression::CreateTable(c)
            }
            Expression::AlterTable(mut a) => {
                for action in &mut a.actions {
                    if let AlterTableAction::AddColumn { column, .. } = action {
                        spark_type(&mut column.data_type);
                    }
                }
                Expression::AlterTable(a)
            }
            Expression::Select(mut s) => {
                super::types::cte_literals_as(&mut s.with, "STRING");
                cross_join(&mut s);
                Expression::Select(s)
            }
            Expression::Union(mut q) => {
                super::types::cte_literals_as(&mut q.with, "STRING");
                Expression::Union(q)
            }
            Expression::Intersect(mut q) => {
                super::types::cte_literals_as(&mut q.with, "STRING");
                Expression::Intersect(q)
            }
            Expression::Except(mut q) => {
                super::types::cte_literals_as(&mut q.with, "STRING");
                Expression::Except(q)
            }
            other => other,
        })
    })
}

fn call(name: &str, args: Vec<Expression>) -> Expression {
    target_func(SPARK, name, args)
}

/// `f` under `name`, its other fields (`DISTINCT`) kept.
fn renamed(mut f: Function, name: &str) -> Expression {
    f.name = name.to_string();
    pin_to_target(&mut f, SPARK);
    Expression::Function(Box::new(f))
}

fn raw(sql: &str) -> Expression {
    Expression::Raw(Raw {
        sql: sql.to_string(),
    })
}

/// A cast to a type the Spark rules named is pinned until `spelling::rewrite`, so polyglot's
/// Spark pass cannot respell it.
fn pin(c: &mut Cast) {
    if matches!(c.to, DataType::Custom { .. }) {
        c.inferred_type = Some(c.to.clone());
    }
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
            call("MD5", vec![a[1].clone()])
        }
        ("GETDATE", 0) => raw("CURRENT_DATE"),
        ("NEWID", 0) => call("UUID", vec![]),
        // Renamed in place, so `DISTINCT` stays (polyglot's `COUNT_BIG` → `COUNT` builds a new
        // call without it).
        ("STDEV", 1) => renamed(f, "STDDEV"),
        ("VAR", 1) => renamed(f, "VARIANCE"),
        ("COUNT_BIG", 1) => renamed(f, "COUNT"),
        ("LOG10", 1) => call("LOG", vec![number(10), a[0].clone()]),
        ("CHARINDEX", 2) => call("INSTR", vec![a[1].clone(), a[0].clone()]),
        ("EOMONTH", 1) => call("last_day", f.args),
        ("SQUARE", 1) => {
            let x = || paren(a[0].clone());
            paren(Expression::Mul(Box::new(BinaryOp::new(x(), x()))))
        }
        ("ISNUMERIC", 1) => {
            let not_null = Expression::IsNull(Box::new(IsNull {
                this: cast(a[0].clone(), named_type("DOUBLE")),
                not: true,
                postfix_form: false,
            }));
            case(not_null, number(1), Some(number(0)))
        }
        ("DATEFROMPARTS", 3) => call("to_date", vec![parts(a, &["-", "-"])]),
        ("DATETIMEFROMPARTS", 7) => call(
            "to_timestamp",
            vec![parts(a, &["-", "-", " ", ":", ":", "."])],
        ),
        // `date_guard` leaves only the date parts Spark reads as T-SQL does, as written.
        ("DATE_PART", 2) => match part_word(&a[0]) {
            Some(word) => call("DATE_PART", vec![string(&word), a[1].clone()]),
            None => Expression::Function(Box::new(f)),
        },
        ("DATEADD", 3) => match part_word(&a[0]) {
            Some(word) => date_add(&word, a[1].clone(), a[2].clone()),
            None => Expression::Function(Box::new(f)),
        },
        // `date_guard` leaves only `d` and `dd` (SqlRender's rules), the rest as written.
        ("DATEDIFF", 3) => verbatim(
            SPARK,
            "datediff",
            vec![var("day"), a[1].clone(), a[2].clone()],
        ),
        ("CONVERT", 2) if matches!(&a[0], Expression::DataType(DataType::Date)) => {
            call("TO_DATE", vec![a[1].clone(), string("yyyy-MM-dd")])
        }
        ("CONVERT", 3) if is_hex_string(&a[1]) && is_number(&a[2], "1") => {
            let Expression::Function(concat) = &a[1] else {
                unreachable!("checked by is_hex_string")
            };
            let mut args = concat.args.clone();
            args[0] = string("x");
            cast(call("CONCAT", args), named_type("BIT(32)"))
        }
        // `date_guard` leaves only `CONVERT(VARCHAR, d, 112)`, SqlRender's rule.
        ("CONVERT", 3) if is_number(&a[2], "112") => a[1].clone(),
        _ => Expression::Function(Box::new(f)),
    }
}

/// `CONCAT('0x', …)`, the argument of SqlRender's `CONVERT(VARBINARY, CONCAT('0x', @a), 1)`.
fn is_hex_string(e: &Expression) -> bool {
    matches!(e, Expression::Function(f)
        if f.name.eq_ignore_ascii_case("CONCAT")
            && f.args.len() == 2
            && string_value(&f.args[0]).is_some_and(|s| s.eq_ignore_ascii_case("0x")))
}

fn is_number(e: &Expression, n: &str) -> bool {
    matches!(e, Expression::Literal(l) if matches!(l.as_ref(), Literal::Number(v) if v == n))
}

fn var(word: &str) -> Expression {
    Expression::Var(Box::new(Var {
        this: word.to_string(),
    }))
}

/// A date part argument as written (`date_guard` leaves it a `Var`).
fn part_word(e: &Expression) -> Option<String> {
    match e {
        Expression::Var(v) => Some(v.this.clone()),
        _ => None,
    }
}

/// `DATEADD(part, n, d)` by SqlRender's spark rows (see the module docs).
fn date_add(word: &str, n: Expression, d: Expression) -> Expression {
    let part = match word.to_ascii_lowercase().as_str() {
        "d" | "dd" => "day".to_string(),
        "m" | "mm" => "month".to_string(),
        "yy" | "yyyy" => "year".to_string(),
        _ => word.to_string(),
    };
    let n = whole_number(n);
    let is_date_column = matches!(&d, Expression::Column(c)
        if c.table.is_none() && !c.name.quoted && is_date_name(&c.name.name));
    let added = verbatim(SPARK, "DATEADD", vec![var(&part), n, d]);
    if is_date_column {
        // A named `DATE`, so [`spelling`] does not read it as a cast to translate.
        cast(added, named_type("DATE"))
    } else {
        added
    }
}

/// `<name>_date`: SqlRender's `@([0-9a-zA-Z_]+_date)date` (matched case-insensitively).
fn is_date_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.strip_suffix("_date").is_some_and(|stem| {
        !stem.is_empty() && stem.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// `n.0` → `n` (SqlRender's `DATEADD(@part,@(-?[0-9]+)a.0,@date)` row).
fn whole_number(e: Expression) -> Expression {
    match e {
        Expression::Literal(l) => match l.as_ref() {
            Literal::Number(v)
                if v.strip_suffix(".0")
                    .is_some_and(|i| !i.is_empty() && i.chars().all(|c| c.is_ascii_digit())) =>
            {
                raw(&v[..v.len() - 2])
            }
            _ => Expression::Literal(l),
        },
        other => other,
    }
}

/// `cast(a0 as string) || '<sep>' || cast(a1 as string) || …`, one separator per later part.
fn parts(a: &[Expression], seps: &[&str]) -> Expression {
    let text = |e: &Expression| cast(e.clone(), named_type("string"));
    let mut out = text(&a[0]);
    for (sep, arg) in seps.iter().zip(&a[1..]) {
        out = concatenation(out, string(sep));
        out = concatenation(out, text(arg));
    }
    out
}

/// A type by SqlRender's spark rules (see the module docs); other types are left to
/// polyglot's Spark pass.
fn spark_type(t: &mut DataType) {
    let name = match &*t {
        DataType::VarChar { .. } | DataType::Text | DataType::TextWithLength { .. } => "STRING",
        ty if super::types::is_varchar_max(ty) => "STRING",
        DataType::Float {
            real_spelling: false,
            ..
        }
        | DataType::Double { .. } => "DOUBLE",
        DataType::Timestamp {
            timezone: false, ..
        } => "TIMESTAMP",
        DataType::Custom { name } => {
            let upper = name.to_ascii_uppercase();
            let word: String = upper
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            match word.as_str() {
                "DATETIME" | "DATETIME2" => "TIMESTAMP",
                "NVARCHAR" | "NCHAR" | "NTEXT" | "TEXT" | "VARCHAR" => "STRING",
                _ => return,
            }
        }
        _ => return,
    };
    *t = named_type(name);
}

/// SqlRender's `CAST(@a AS varchar(@b)) +` / `+ CAST(@a AS varchar(@b))` rows (and the ones
/// without a length): a cast to `VARCHAR` right next to a `+` that is a concatenation becomes
/// `SUBSTRING(CAST(a AS string), 0, n)` (`CAST(a AS string)`). SqlRender's `+ '@a'` / `'@a' +`
/// rows come first: a `+` with a string literal on its other side is already `||`, so the cast
/// stays a plain cast. The `CAST(…) +` rows run before the `+ CAST(…)` rows, here too.
fn concat_casts(e: Expression) -> polyglot_sql::Result<Expression> {
    let e = transform_all(e, &|n| match n {
        Expression::Add(mut op) if is_concatenation(&Expression::Add(op.clone())) => {
            if !is_string_literal(leftmost(&op.right)) {
                substring_cast(rightmost_mut(&mut op.left));
            }
            Ok(Expression::Add(op))
        }
        other => Ok(other),
    })?;
    transform_all(e, &|n| match n {
        Expression::Add(mut op) if is_concatenation(&Expression::Add(op.clone())) => {
            if !is_string_literal(rightmost(&op.left)) {
                substring_cast(leftmost_mut(&mut op.right));
            }
            Ok(Expression::Add(op))
        }
        other => Ok(other),
    })
}

/// The operand written last in `e` (`b` in `a + b`).
fn rightmost(mut e: &Expression) -> &Expression {
    while let Expression::Add(op) = e {
        e = &op.right;
    }
    e
}

fn rightmost_mut(mut e: &mut Expression) -> &mut Expression {
    while let Expression::Add(op) = e {
        e = &mut op.right;
    }
    e
}

/// The operand written first in `e` (`a` in `a + b`).
fn leftmost(mut e: &Expression) -> &Expression {
    while let Expression::Add(op) = e {
        e = &op.left;
    }
    e
}

fn leftmost_mut(mut e: &mut Expression) -> &mut Expression {
    while let Expression::Add(op) = e {
        e = &mut op.left;
    }
    e
}

fn is_string_literal(e: &Expression) -> bool {
    matches!(e, Expression::Literal(l) if matches!(l.as_ref(), Literal::String(_)))
}

/// `CAST(a AS VARCHAR(n))` → `SUBSTRING(CAST(a AS string), 0, n)`, `CAST(a AS VARCHAR)` →
/// `CAST(a AS string)`; anything else unchanged.
fn substring_cast(e: &mut Expression) {
    let Expression::Cast(c) = e else { return };
    let DataType::VarChar { length, .. } = &c.to else {
        return;
    };
    let length = *length;
    let as_string = cast(c.this.clone(), named_type("string"));
    *e = match length {
        Some(n) => call(
            "SUBSTRING",
            vec![as_string, number(0), number(i64::from(n))],
        ),
        None => as_string,
    };
}

/// `FROM (a) x, (b) y` → `FROM (a) x CROSS JOIN (b) y` (SqlRender's
/// `SELECT @columns FROM (@a) @x,(@b) @y;` row).
fn cross_join(s: &mut Select) {
    let is_subquery = |e: &Expression| matches!(e, Expression::Subquery(q) if q.alias.is_some());
    let Some(from) = s.from.as_mut() else { return };
    if from.expressions.len() == 2 && from.expressions.iter().all(is_subquery) {
        let second = from.expressions.pop().expect("two items");
        s.joins.insert(0, cross(second));
    }
}

fn cross(this: Expression) -> Join {
    Join {
        this,
        on: None,
        using: Vec::new(),
        kind: JoinKind::Cross,
        use_inner_keyword: false,
        use_outer_keyword: false,
        deferred_condition: false,
        join_hint: None,
        match_condition: None,
        pivots: Vec::new(),
        comments: Vec::new(),
        nesting_group: 0,
        directed: false,
        nearest: None,
    }
}

// ---------------------------------------------------------------------------------------------
// Target side

/// SqlRender's `CAST(@a AS DATE)` row: a cast to `DATE` reads `yyyyMMdd` text too,
/// `IF(try_cast(a AS DATE) IS NULL, to_date(cast(a AS STRING), 'yyyyMMdd'), try_cast(a AS
/// DATE))`, printed as SqlRender writes it. A cast a rule built (pinned, such as the one around
/// a `DATEADD` of a `_date` column) is not one.
///
/// Before that, so that every part of the tree a later pass prints as text reads as the
/// statement polyglot writes: a `FROM a, b` list is kept as written (polyglot's Spark
/// generator prints it as `a CROSS JOIN b` unless it generates a whole T-SQL statement), and
/// the quoted self-alias polyglot gives a CTE's column inside a `CREATE TABLE … AS`
/// (`b AS \`b\``) is dropped, and an unrendered parameter is written `@name`.
pub(crate) fn spelling(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let d = writer(ctx)?;
    transform_all(e, &|n| match n {
        Expression::Select(mut s) => {
            comma_joins(&mut s);
            Ok(Expression::Select(s))
        }
        Expression::Alias(a) if is_quoted_self_alias(&a) => Ok(a.this),
        // An unrendered SqlRender parameter (the only named parameter in the T-SQL input,
        // `ohdsi_dialect::protect_params`) stays `@name`; polyglot's Spark pass makes it
        // `${name}`.
        Expression::Parameter(p) if p.name.is_some() => {
            Ok(raw(&format!("@{}", p.name.unwrap_or_default())))
        }
        // A type a rule named, exactly as named (polyglot's Spark generator prints a type
        // named `BIT(…)` as `BOOLEAN`).
        Expression::Cast(c) if is_pinned(&c) => {
            let DataType::Custom { name } = &c.to else {
                unreachable!("checked by is_pinned")
            };
            Ok(raw(&format!("CAST({} AS {name})", d.generate(&c.this)?)))
        }
        Expression::Cast(c) if c.to == DataType::Date && c.inferred_type.is_none() => {
            let x = d.generate(&c.this)?;
            Ok(raw(&date_cast(&x)))
        }
        other => Ok(other),
    })
}

fn is_pinned(c: &Cast) -> bool {
    matches!((&c.to, &c.inferred_type), (DataType::Custom { name }, Some(DataType::Custom { name: pinned })) if name == pinned)
}

/// `FROM a, b` → `FROM a` with an implicit join `, b`, which the generator prints as written.
/// Used by spark and impala.
pub(super) fn comma_joins(s: &mut Select) {
    let Some(from) = s.from.as_mut() else { return };
    if from.expressions.len() < 2 {
        return;
    }
    let rest: Vec<Join> = from
        .expressions
        .drain(1..)
        .map(|this| Join {
            kind: JoinKind::Implicit,
            ..cross(this)
        })
        .collect();
    s.joins.splice(0..0, rest);
}

/// `b AS \`b\``: an unquoted column aliased by its own name, quoted.
fn is_quoted_self_alias(a: &Alias) -> bool {
    a.alias.quoted
        && a.column_aliases.is_empty()
        && matches!(&a.this, Expression::Column(c) if !c.name.quoted && c.name.name == a.alias.name)
}

/// SqlRender's spark text for `CAST(x AS DATE)`.
fn date_cast(x: &str) -> String {
    format!(
        "IF(try_cast({x} AS DATE) IS NULL, to_date(cast({x} AS STRING), 'yyyyMMdd'), \
         try_cast({x} AS DATE))"
    )
}

/// Last target pass: the statement-level rules (see the module docs). A statement SqlRender
/// writes in a shape polyglot has no node for becomes a `Command` printed from the translated
/// nodes by the write dialect's generator.
pub(crate) fn statements(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let d = writer(ctx)?;
    match e {
        Expression::CreateTable(ct) if ct.as_select.is_some() || !ct.columns.is_empty() => {
            command(create_table(*ct, ctx, &d)?)
        }
        // Any other `CREATE TABLE` (`LIKE`): as written, after SqlRender's `DROP TABLE IF EXISTS`
        // for an emulated temp table.
        Expression::CreateTable(mut ct) => {
            if !remove_property(&mut ct, EMULATED_TEMP) || ct.if_not_exists {
                return Ok(Expression::CreateTable(ct));
            }
            let name = table_name(&ct.name, &d)?;
            let create = d.generate(&Expression::CreateTable(ct))?;
            match drop_if_exists(&name, ctx) {
                Some(drop) => command(format!("{drop};\n{create}")),
                None => command(create),
            }
        }
        Expression::CreateIndex(ci) => match (ci.clustered.as_deref(), ci.unique) {
            (Some(CLUSTERED), false) => command(String::new()),
            (Some(CLUSTERED), true) => {
                let columns = ci
                    .columns
                    .iter()
                    .map(|c| d.generate(&Expression::Identifier(c.column.clone())))
                    .collect::<polyglot_sql::Result<Vec<_>>>()?;
                command(format!(
                    "ALTER TABLE {} ADD CONSTRAINT {} UNIQUE({})",
                    table_name(&ci.table, &d)?,
                    d.generate(&Expression::Identifier(ci.name.clone()))?,
                    columns.join(", ")
                ))
            }
            _ => command(NO_INDEXES.to_string()),
        },
        Expression::DropIndex(_) => command(NO_INDEXES.to_string()),
        Expression::Analyze(a) => match a.this.as_deref() {
            Some(t) => command(format!(
                "ANALYZE TABLE {} COMPUTE STATISTICS",
                d.generate(t)?
            )),
            None => Ok(Expression::Analyze(a)),
        },
        Expression::AlterTable(a) => alter_table(*a, &d),
        other => Ok(other),
    }
}

/// A `CREATE TABLE` with a column list or a query, as SqlRender writes it (see the module
/// docs).
fn create_table(
    mut ct: CreateTable,
    ctx: &TransformCtx,
    d: &Dialect,
) -> polyglot_sql::Result<String> {
    let temp = remove_property(&mut ct, EMULATED_TEMP);
    let name = table_name(&ct.name, d)?;
    let key = match distribution(&ctx.hints) {
        Some(Distribution::Key(k)) => Some(k),
        _ => None,
    };
    let mut views = Vec::new();
    let body = match ct.as_select.take() {
        Some(mut query) => {
            // SqlRender's `WITH @with SELECT @c INTO @d FROM @e;` row; its hint rows keep the
            // CTEs in the query.
            let with = if key.is_none() {
                take_with(&mut query)
            } else {
                None
            };
            let mut body = super::tsql::select_layout(&query, d)?;
            // Without a `FROM`, SqlRender's `SELECT @a INTO @b WHERE @c;` and
            // `… GROUP BY @c;` rows still break the line after `SELECT`.
            if !body.contains('\n') {
                if let Some(rest) = body.strip_prefix("SELECT ") {
                    body = format!("SELECT\n{rest}");
                }
            }
            match with {
                Some(with) => {
                    for cte in &with.ctes {
                        views.push(view(cte, d)?);
                    }
                    format!("({body})")
                }
                None => body,
            }
        }
        None => {
            let columns = ct
                .columns
                .iter()
                .map(|c| {
                    let value = if c.data_type == DataType::Date {
                        date_cast("NULL")
                    } else {
                        let ty = d.generate(&Expression::DataType(c.data_type.clone()))?;
                        if ty.trim().is_empty() {
                            // SqlRender fails here too; `CAST(NULL AS )` would fail on Spark.
                            return Err(polyglot_sql::Error::Unsupported {
                                feature: format!(
                                    "a CREATE TABLE column without a type ({})",
                                    c.name.name
                                ),
                                dialect: "spark".into(),
                            });
                        }
                        format!("CAST(NULL AS {})", column_type(&ty))
                    };
                    let col = d.generate(&Expression::Identifier(c.name.clone()))?;
                    Ok(format!("{value} AS {col}"))
                })
                .collect::<polyglot_sql::Result<Vec<_>>>()?;
            format!("SELECT\n{} WHERE 1 = 0", columns.join(",\n\t"))
        }
    };
    let exists = if ct.if_not_exists {
        "IF NOT EXISTS "
    } else {
        ""
    };
    let mut out = String::new();
    for v in views {
        out.push_str(&v);
        out.push_str(";\n");
    }
    if temp && !ct.if_not_exists {
        if let Some(drop) = drop_if_exists(&name, ctx) {
            out.push_str(&drop);
            out.push_str(";\n");
        }
    }
    out.push_str(&format!(
        "CREATE TABLE {exists}{name}\nUSING DELTA\nAS\n{body}"
    ));
    if let Some(key) = key {
        out.push_str(&format!(";\nOPTIMIZE {name} ZORDER BY {key}"));
    }
    Ok(out)
}

/// A column type in SqlRender's `sparkCreateTable` spelling: lower case (it lowercases the
/// column list), except the names its type rules write after that (`STRING`, `TIMESTAMP`,
/// `DOUBLE`).
fn column_type(ty: &str) -> String {
    if matches!(ty, "STRING" | "TIMESTAMP" | "DOUBLE") {
        ty.to_string()
    } else {
        ty.to_ascii_lowercase()
    }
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

/// `DROP VIEW IF EXISTS c; CREATE TEMPORARY VIEW c [(cols)] AS (…)` for one CTE.
fn view(cte: &Cte, d: &Dialect) -> polyglot_sql::Result<String> {
    let name = d.generate(&Expression::Identifier(cte.alias.clone()))?;
    let columns = if cte.columns.is_empty() {
        String::new()
    } else {
        let cols = cte
            .columns
            .iter()
            .map(|c| d.generate(&Expression::Identifier(c.clone())))
            .collect::<polyglot_sql::Result<Vec<_>>>()?;
        format!(" ({})", cols.join(", "))
    };
    let body = d.generate(&cte.this)?;
    Ok(format!(
        "DROP VIEW IF EXISTS {name}; CREATE TEMPORARY VIEW {name}{columns} AS ({body})"
    ))
}

/// `ALTER TABLE t ADD …` by SqlRender's spark rows (see the module docs); any other `ALTER
/// TABLE` unchanged.
fn alter_table(a: AlterTable, d: &Dialect) -> polyglot_sql::Result<Expression> {
    let adds = a
        .actions
        .iter()
        .all(|x| matches!(x, AlterTableAction::AddColumn { .. }));
    if !adds || a.actions.is_empty() {
        return Ok(Expression::AlterTable(Box::new(a)));
    }
    let mut head = a.clone();
    head.actions.clear();
    // The text of `ALTER TABLE t ADD COLUMN <column>`, and of the column alone.
    let added = |action: AlterTableAction| -> polyglot_sql::Result<(String, String)> {
        let mut one = head.clone();
        one.actions = vec![action];
        let text = d.generate(&Expression::AlterTable(Box::new(one)))?;
        let column = text
            .split_once(" ADD COLUMN ")
            .map(|(_, c)| c.to_string())
            .ok_or_else(|| {
                polyglot_sql::Error::Internal(format!("unexpected ALTER TABLE text: {text}"))
            })?;
        Ok((text, column))
    };
    let table = table_name(&a.name, d)?;
    if a.actions.len() > 1 {
        let columns = a
            .actions
            .iter()
            .map(|x| added(x.clone()).map(|(_, c)| c))
            .collect::<polyglot_sql::Result<Vec<_>>>()?;
        return command(format!(
            "ALTER TABLE {table} ADD COLUMNS ({})",
            columns.join(", ")
        ));
    }
    let AlterTableAction::AddColumn { column, .. } = &a.actions[0] else {
        unreachable!("checked above")
    };
    let mut column = column.clone();
    let default = column.default.take().or_else(|| {
        let at = column
            .constraints
            .iter()
            .position(|c| matches!(c, ColumnConstraint::Default(_)))?;
        match column.constraints.remove(at) {
            ColumnConstraint::Default(e) => Some(e),
            _ => None,
        }
    });
    let Some(default) = default else {
        return Ok(Expression::AlterTable(Box::new(a)));
    };
    column
        .constraint_order
        .retain(|c| !matches!(c, ConstraintType::Default));
    let name = d.generate(&Expression::Identifier(column.name.clone()))?;
    let (add, _) = added(AlterTableAction::AddColumn {
        column,
        if_not_exists: false,
        position: None,
    })?;
    command(format!(
        "{add};\nALTER TABLE {table} SET TBLPROPERTIES('delta.feature.allowColumnDefaults' = \
         'supported');\nALTER TABLE {table} ALTER COLUMN {name} SET DEFAULT {}",
        d.generate(&default)?
    ))
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::tr;
    use crate::dialect::TargetDialect;
    use crate::TranslateOptions;

    fn spark(sql: &str) -> String {
        tr(sql, TargetDialect::Spark)
    }

    /// `CREATE TABLE … LIKE` of a temp table: SqlRender 1.20.0's `DROP TABLE IF EXISTS` first, and
    /// no marker property. Its `IF OBJECT_ID … IS NULL` form becomes `IF NOT EXISTS`, as the
    /// column-list form does.
    #[test]
    fn create_table_like() {
        assert_eq!(
            spark("CREATE TABLE #t LIKE s;"),
            "DROP TABLE IF EXISTS abcdefght;\nCREATE TABLE abcdefght LIKE s;"
        );
        assert_eq!(
            spark("IF OBJECT_ID('tempdb..#t','U') IS NULL CREATE TABLE #t LIKE s;"),
            "CREATE TABLE IF NOT EXISTS abcdefght LIKE s;"
        );
        assert_eq!(spark("CREATE TABLE p LIKE s;"), "CREATE TABLE p LIKE s;");
    }

    /// `+` between two columns stays `+`, as in SqlRender: without column types it cannot be told
    /// from addition, so two string columns give `NULL` on Spark (a known limitation).
    #[test]
    fn plus_between_columns_stays_plus() {
        assert_eq!(
            spark("SELECT a + b, a + 'x' FROM t;"),
            "SELECT a + b, a || 'x' FROM t;"
        );
    }

    /// A column without a type has no `CAST(NULL AS <type>)`: an error, as in SqlRender 1.20.0
    /// (an `ArrayIndexOutOfBoundsException`), not `CAST(NULL AS )`.
    #[test]
    fn typeless_column_is_an_error() {
        let opts = crate::TranslateOptions::new().with_session_id("abcdefgh");
        assert_eq!(
            crate::translate("CREATE TABLE #t (c1);", TargetDialect::Spark, &opts),
            Err(crate::TranslateError::Engine(
                "Unsupported: a CREATE TABLE column without a type (c1) is not supported in \
                 spark"
                    .into()
            ))
        );
    }

    /// A global temp name (`##g`) is emulated, each `#` becoming the session id, as SqlRender
    /// 1.20.0 writes it (its random session id replaced by the test's `abcdefgh`).
    #[test]
    fn global_temp_names() {
        let sql = "CREATE TABLE ##g (a INT); SELECT ##g.a FROM ##g; DROP TABLE ##g; \
                   SELECT a INTO ##h FROM t; INSERT INTO ##g SELECT 1; \
                   SELECT * FROM #t1 JOIN ##g ON #t1.a = ##g.a;";
        // SqlRender, without a temp emulation schema, exactly (up to its whitespace).
        assert_eq!(
            spark(sql),
            "DROP TABLE IF EXISTS abcdefghabcdefghg;\nCREATE TABLE abcdefghabcdefghg\n\
             USING DELTA\nAS\nSELECT\nCAST(NULL AS int) AS a WHERE 1 = 0;\n\
             SELECT abcdefghabcdefghg.a FROM abcdefghabcdefghg;\n\
             DROP TABLE abcdefghabcdefghg;\n\
             DROP TABLE IF EXISTS abcdefghabcdefghh;\nCREATE TABLE abcdefghabcdefghh\n\
             USING DELTA\nAS\nSELECT\na\nFROM\nt;\n\
             INSERT INTO abcdefghabcdefghg SELECT 1;\n\
             SELECT * FROM abcdefght1 JOIN abcdefghabcdefghg ON abcdefght1.a = abcdefghabcdefghg.a;"
        );
        // With temp emulation schema `tmp` SqlRender writes `tmp.abcdefghtmp.abcdefghg`, a
        // three-part name Spark reads as `catalog.schema.table`; the schema is written once.
        let opts = TranslateOptions {
            temp_emulation_schema: Some("tmp".into()),
            session_id: Some("abcdefgh".into()),
        };
        let with_schema = |sql: &str| {
            crate::translate::translate_any_target(sql, TargetDialect::Spark, &opts).unwrap()
        };
        assert_eq!(
            with_schema("CREATE TABLE ##g (a INT);"),
            "DROP TABLE IF EXISTS tmp.abcdefghabcdefghg;\nCREATE TABLE tmp.abcdefghabcdefghg\n\
             USING DELTA\nAS\nSELECT\nCAST(NULL AS int) AS a WHERE 1 = 0;"
        );
        assert_eq!(
            with_schema("SELECT ##g.a FROM ##g JOIN #t1 ON #t1.a = ##g.a;"),
            "SELECT abcdefghabcdefghg.a FROM tmp.abcdefghabcdefghg JOIN tmp.abcdefght1 \
             ON abcdefght1.a = abcdefghabcdefghg.a;"
        );
    }

    #[test]
    fn literals_and_quoted_names() {
        assert_eq!(
            spark("SELECT 'a\\b', 'it''s', \"x y\", [z], \"@x\", [@y] FROM t"),
            "SELECT 'a\\\\b', CONCAT('it','\\047','s'), `x y`, `z`, `@x`, `@y` FROM t"
        );
        // An unrendered parameter stays `@p`, not polyglot's `${p}`.
        assert_eq!(
            spark("SELECT * FROM t WHERE a = @p;"),
            "SELECT * FROM t WHERE a = @p;"
        );
    }

    #[test]
    fn joins() {
        assert_eq!(
            spark("SELECT a FROM (SELECT b) x, (SELECT c) y;"),
            "SELECT a FROM (SELECT b) AS x CROSS JOIN (SELECT c) AS y;"
        );
        // A comma join of tables stays a comma join.
        assert_eq!(
            spark("SELECT * FROM a, b WHERE a.x = b.x;"),
            "SELECT * FROM a, b WHERE a.x = b.x;"
        );
        assert_eq!(
            spark("SELECT a.x FROM (SELECT x FROM t) a, b;"),
            "SELECT a.x FROM (SELECT x FROM t) AS a, b;"
        );
    }

    #[test]
    fn types() {
        assert_eq!(
            spark("SELECT CAST(a AS NVARCHAR(10)), CAST(b AS FLOAT), CAST(c AS DATE) FROM t;"),
            "SELECT CAST(a AS STRING), CAST(b AS DOUBLE), IF(try_cast(c AS DATE) IS NULL, \
             to_date(cast(c AS STRING), 'yyyyMMdd'), try_cast(c AS DATE)) FROM t;"
        );
    }

    #[test]
    fn select_into_ctes_become_views() {
        assert_eq!(
            spark("WITH a AS (select b) SELECT c INTO d FROM e;"),
            "DROP VIEW IF EXISTS a; CREATE TEMPORARY VIEW a AS (SELECT b);\n\
             CREATE TABLE d\nUSING DELTA\nAS\n(SELECT\nc\nFROM\ne);"
        );
        // A CTE column list is kept on the view (beyond SqlRender, which drops it).
        assert_eq!(
            spark("WITH a (x, y) AS (SELECT 1, 2) SELECT x INTO d FROM a;"),
            "DROP VIEW IF EXISTS a; CREATE TEMPORARY VIEW a (x, y) AS (SELECT 1, 2);\n\
             CREATE TABLE d\nUSING DELTA\nAS\n(SELECT\nx\nFROM\na);"
        );
        assert_eq!(
            spark("SELECT * INTO c FROM a, b;"),
            "CREATE TABLE c\nUSING DELTA\nAS\nSELECT\n*\nFROM\na, b;"
        );
        // A CTE outside `SELECT … INTO` stays a CTE.
        assert_eq!(
            spark("WITH q AS (SELECT b FROM t) SELECT b FROM q;"),
            "WITH q AS (SELECT b FROM t) SELECT b FROM q;"
        );
    }

    #[test]
    fn distribution_hint_adds_optimize() {
        assert_eq!(
            spark(
                "--HINT DISTRIBUTE_ON_KEY(k)\nWITH a AS (SELECT k FROM t) SELECT k INTO d FROM a;"
            ),
            "--HINT DISTRIBUTE_ON_KEY(k)\nCREATE TABLE d\nUSING DELTA\nAS\n\
             WITH a AS (SELECT k FROM t) SELECT\nk\nFROM\na;\nOPTIMIZE d ZORDER BY k;"
        );
    }

    #[test]
    fn create_table_with_columns() {
        assert_eq!(
            spark(
                "CREATE TABLE #t (a INT NOT NULL, b DATETIME, c DECIMAL(10, 2), d DATE, \
                 e VARCHAR(10));"
            ),
            "DROP TABLE IF EXISTS abcdefght;\nCREATE TABLE abcdefght\nUSING DELTA\nAS\nSELECT\n\
             CAST(NULL AS int) AS a,\n\tCAST(NULL AS TIMESTAMP) AS b,\n\t\
             CAST(NULL AS numeric(10, 2)) AS c,\n\t\
             IF(try_cast(NULL AS DATE) IS NULL, to_date(cast(NULL AS STRING), 'yyyyMMdd'), \
             try_cast(NULL AS DATE)) AS d,\n\tCAST(NULL AS STRING) AS e WHERE 1 = 0;"
        );
        // An unterminated statement stays unterminated.
        assert_eq!(
            spark("CREATE TABLE #t (a INT)"),
            "DROP TABLE IF EXISTS abcdefght;\nCREATE TABLE abcdefght\nUSING DELTA\nAS\nSELECT\n\
             CAST(NULL AS int) AS a WHERE 1 = 0"
        );
    }

    #[test]
    fn alter_table() {
        assert_eq!(
            spark("ALTER TABLE t ADD a INT DEFAULT 0;"),
            "ALTER TABLE t ADD COLUMN a INT;\n\
             ALTER TABLE t SET TBLPROPERTIES('delta.feature.allowColumnDefaults' = 'supported');\n\
             ALTER TABLE t ALTER COLUMN a SET DEFAULT 0;"
        );
        assert_eq!(
            spark("ALTER TABLE t ADD a INT, b VARCHAR(10);"),
            "ALTER TABLE t ADD COLUMNS (a INT, b STRING);"
        );
    }

    #[test]
    fn indexes_and_statistics() {
        assert_eq!(
            spark("UPDATE STATISTICS #t;"),
            "ANALYZE TABLE abcdefght COMPUTE STATISTICS;"
        );
        assert_eq!(
            spark("CREATE UNIQUE CLUSTERED INDEX i ON #t (a);"),
            "ALTER TABLE abcdefght ADD CONSTRAINT i UNIQUE(a);"
        );
        assert_eq!(
            spark("CREATE INDEX i ON t (a);"),
            "-- spark does not support indexes;"
        );
        assert_eq!(
            spark("DROP INDEX i ON t;"),
            "-- spark does not support indexes;"
        );
    }
}
