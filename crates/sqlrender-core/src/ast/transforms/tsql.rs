//! SQL Server, PDW and Synapse (the T-SQL family; one profile, told apart by `ctx.target`).
//!
//! The source is T-SQL already, so SqlRender changes little; everything else is written as
//! polyglot's T-SQL generator prints it. polyglot runs no source transform for T-SQL → T-SQL,
//! so the "source" rewrites here ([`rewrite`], [`distribute`]) run as pre-target transforms,
//! on the tree as parsed (see `profile::SQLSERVER`). SqlRender's rules for the family:
//!
//! **Text, before parsing** ([`dbplyr_aliases`]): dbplyr's `...1` column names, which do not
//! parse, become `xxx1`; on SQL Server (and Snowflake) the dots of a qualified name in front of
//! one become `x` as well (`cdm.dbo.t...1` → `cdmxdboxtxxx1`). The pass is shared with every
//! other profile but SQLite extended's, as SqlRender's rows are.
//!
//! **SQL Server and Synapse** ([`statements`]):
//! - `DROP TABLE IF EXISTS t` → `IF OBJECT_ID('t', 'U') IS NOT NULL DROP TABLE t`
//!   (`'tempdb..#t'` for a temp table). polyglot reads SQL Server's own
//!   `IF OBJECT_ID(…) IS NOT NULL DROP TABLE t` as a `DROP TABLE IF EXISTS` that keeps the
//!   `OBJECT_ID` arguments; it is written back as it came, on every member.
//! - `CREATE TABLE IF NOT EXISTS t (…)` → `IF OBJECT_ID('t', 'U') IS NULL CREATE TABLE t (…)`.
//!
//! **PDW and Synapse**:
//! - `DEFAULT GETDATE()` on a column is dropped ([`rewrite`]).
//! - `VARCHAR(MAX)` → `VARCHAR(1000)` (PDW) / `VARCHAR(8000)` (Synapse) ([`rewrite`]).
//! - A plain `CREATE INDEX` on a temp table becomes a comment saying the target has no
//!   non-clustered indexes on temp tables; any other plain `CREATE INDEX` loses its `WHERE`
//!   filter ([`statements`]).
//!
//! **Synapse**: `IIF(c, a, b)` → `CASE WHEN c THEN a ELSE b END` ([`rewrite`]).
//!
//! **PDW** (every table is distributed):
//! - `[WITH …] SELECT … INTO t FROM …` → `CREATE TABLE t WITH (DISTRIBUTION = …) AS …`
//!   ([`distribute`], rendered by [`statements`] in SqlRender's layout: `AS`, `SELECT`, the
//!   select list and `FROM` on lines of their own).
//! - The distribution of a new table (`SELECT … INTO` or `CREATE TABLE` with a column list,
//!   when none is written): a `--HINT DISTRIBUTE_ON_KEY(k)` / `DISTRIBUTE_ON_RANDOM` first
//!   ([`super::hints::place`]), else `HASH(subject_id)`, `HASH(person_id)` or
//!   `HASH(analysis_id)`, in that order, if the table gets such a column, else `REPLICATE`.
//!   As in SqlRender's patterns, a select-list item counts only when another item follows
//!   it, and only without `INTO`'s `FROM` the table is always `REPLICATE`.
//! - A temp table's distribution also gets `LOCATION = USER_DB`.
//! - `CREATE TABLE`, `DROP TABLE` and `TRUNCATE TABLE` are preceded by
//!   `IF XACT_STATE() = 1 COMMIT;` (PDW cannot run DDL inside a transaction).
//!
//! **Every member**:
//! - `IF <condition> <statement>` (other than `IF OBJECT_ID(…) IS NOT NULL DROP TABLE`, which
//!   polyglot reads as a `DROP TABLE`) passes through: the condition as written, the statement
//!   translated ([`conditional`]).
//! - `INT` and `TEXT` stay as written ([`spelling`], [`rewrite`]); polyglot's T-SQL generator
//!   prints `INTEGER` and `VARCHAR(MAX)`. `COMMIT` stays `COMMIT` ([`statements`]).
//! - A written `CREATE TABLE … AS` stays on PDW and Synapse, where it is native; on SQL
//!   Server polyglot writes it as `SELECT … INTO` ([`statements`]).

use super::hints::DISTRIBUTION;
use super::statements::{into_as_create_table, leftmost_select};
use super::temp_tables::is_temp;
use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use crate::tokenize::tokenize_sql;
use polyglot_sql::expressions::{
    AlterTableAction, Case, ColumnDef, Command, ConstraintType, CreateTable, DataType, Select,
    TableRef,
};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{Dialect, Expression};

/// Table property holding the distribution [`distribute`] infers. A written or hinted
/// `DISTRIBUTION` wins; [`statements`] always removes it.
pub(super) const DEFAULT_DISTRIBUTION: &str = "ohdsi:default-distribution";

/// Columns SqlRender hash-distributes a PDW table on, in order of preference.
const DISTRIBUTION_KEYS: [&str; 3] = ["subject_id", "person_id", "analysis_id"];

const XACT_COMMIT: &str = "IF XACT_STATE() = 1 COMMIT; ";

// ---------------------------------------------------------------------------------------------
// Text, before parsing

/// dbplyr's `...<digits>` / `...y` name suffixes (see the module docs). `None`: unchanged.
///
/// SqlRender has the rule for every target in this crate but SQLite extended, whose rows hold
/// no such pattern (`...1` is left there, and does not parse).
pub(crate) fn dbplyr_aliases(stmt: &str, ctx: &TransformCtx) -> Option<String> {
    if ctx.target == TargetDialect::SqliteExtended || !stmt.contains("...") {
        return None;
    }
    let tokens = tokenize_sql(stmt);
    let bytes = stmt.as_bytes();
    // Byte offsets of each `...` (three adjacent `.` tokens outside quotes) followed directly
    // by a token of digits or `y`.
    let mut hits = Vec::new();
    for w in tokens.windows(4) {
        let dots = w[..3].iter().all(|t| t.text == "." && !t.in_quotes)
            && w[0].end == w[1].start
            && w[1].end == w[2].start
            && w[2].end == w[3].start;
        let suffix = &w[3].text;
        let numbered = !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit());
        if dots && (numbered || suffix == "y") {
            hits.push((w[0].start, numbered));
        }
    }
    if hits.is_empty() {
        return None;
    }
    let mut out = bytes.to_vec();
    for (at, numbered) in hits {
        out[at..at + 3].copy_from_slice(b"xxx");
        if numbered
            && matches!(
                ctx.target,
                TargetDialect::SqlServer | TargetDialect::Snowflake
            )
        {
            // `.@p2...@p3` twice: the first two dots of the run of non-blanks in front.
            let run_start = stmt[..at]
                .rfind(|c: char| c.is_whitespace())
                .map_or(0, |i| i + 1);
            for _ in 0..2 {
                let found = (run_start..at.saturating_sub(1)).find(|&i| out[i] == b'.');
                match found {
                    Some(i) => out[i] = b'x',
                    None => break,
                }
            }
        }
    }
    String::from_utf8(out).ok()
}

// ---------------------------------------------------------------------------------------------
// Before polyglot's T-SQL transform (pre-target; the tree as parsed)

/// Column and type rewrites, Synapse's `IIF` (see the module docs).
pub(crate) fn rewrite(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let varchar_max = match ctx.target {
        TargetDialect::Pdw => Some("VARCHAR(1000)"),
        TargetDialect::Synapse => Some("VARCHAR(8000)"),
        _ => None,
    };
    let distributed = varchar_max.is_some();
    let synapse = ctx.target == TargetDialect::Synapse;
    let sized = |t: &mut DataType| match t {
        // polyglot's T-SQL generator prints `TEXT` as `VARCHAR(MAX)`, another type.
        DataType::Text => {
            *t = DataType::Custom {
                name: "TEXT".into(),
            }
        }
        DataType::Custom { name } => {
            if let Some(size) = varchar_max {
                if name.to_ascii_uppercase().replace(' ', "") == "VARCHAR(MAX)" {
                    *name = size.to_string();
                }
            }
        }
        _ => {}
    };
    let no_getdate_default = |col: &mut ColumnDef| {
        if distributed {
            no_getdate_default(col);
        }
    };
    transform_all(e, &|n| {
        Ok(match n {
            Expression::IfFunc(f) if synapse => Expression::Case(Box::new(Case {
                operand: None,
                whens: vec![(f.condition, f.true_value)],
                else_: f.false_value,
                comments: Vec::new(),
                inferred_type: None,
            })),
            Expression::CreateTable(mut c) => {
                for col in &mut c.columns {
                    no_getdate_default(col);
                    sized(&mut col.data_type);
                }
                Expression::CreateTable(c)
            }
            Expression::AlterTable(mut a) => {
                for action in &mut a.actions {
                    if let AlterTableAction::AddColumn { column, .. } = action {
                        no_getdate_default(column);
                        sized(&mut column.data_type);
                    }
                }
                Expression::AlterTable(a)
            }
            Expression::Cast(mut c) => {
                sized(&mut c.to);
                Expression::Cast(c)
            }
            Expression::DataType(mut t) => {
                sized(&mut t);
                Expression::DataType(t)
            }
            other => other,
        })
    })
}

/// `[CONSTRAINT c] DEFAULT GETDATE()` → nothing (polyglot drops the constraint name).
fn no_getdate_default(col: &mut ColumnDef) {
    let getdate = matches!(&col.default, Some(Expression::Function(f))
        if f.name.eq_ignore_ascii_case("GETDATE") && f.args.is_empty());
    if getdate {
        col.default = None;
        col.constraint_order
            .retain(|c| *c != ConstraintType::Default);
    }
}

/// PDW: `SELECT … INTO` → `CREATE TABLE … AS`, and the distribution a new table gets when
/// none is written (see the module docs).
pub(crate) fn distribute(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    if ctx.target != TargetDialect::Pdw {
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
                .map_or_else(|| "REPLICATE".to_string(), query_distribution);
            ct.with_properties
                .push((DEFAULT_DISTRIBUTION.to_string(), d));
            Expression::CreateTable(ct)
        }
        Expression::CreateTable(mut ct)
            if ct.as_select.is_none()
                && !ct.columns.is_empty()
                && ct.with_properties.is_empty() =>
        {
            let d = key(|k| {
                ct.columns
                    .iter()
                    .any(|c| c.name.name.eq_ignore_ascii_case(k))
            });
            ct.with_properties
                .push((DEFAULT_DISTRIBUTION.to_string(), d));
            Expression::CreateTable(ct)
        }
        other => other,
    })
}

/// The distribution of a table made from `select` (the first branch of the query).
fn query_distribution(select: &mut Select) -> String {
    if select.from.is_none() {
        return "REPLICATE".to_string();
    }
    // Every item but the last: SqlRender's pattern is `@a1 person_id, @a2`.
    let items = &select.expressions[..select.expressions.len().saturating_sub(1)];
    key(|k| {
        items.iter().any(|item| match item {
            Expression::Column(c) => !c.name.quoted && c.name.name.eq_ignore_ascii_case(k),
            Expression::Alias(a) => !a.alias.quoted && a.alias.name.eq_ignore_ascii_case(k),
            _ => false,
        })
    })
}

/// `HASH(<first key that has>)`, else `REPLICATE`.
fn key(has: impl Fn(&str) -> bool) -> String {
    DISTRIBUTION_KEYS
        .iter()
        .find(|k| has(k))
        .map_or_else(|| "REPLICATE".to_string(), |k| format!("HASH({k})"))
}

// ---------------------------------------------------------------------------------------------
// Target side

/// Every member: `INT` as written in T-SQL rather than polyglot's `INTEGER`.
pub(crate) fn spelling(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    int_as_written(e)
}

/// A written `INT` as `INT`, not polyglot's `INTEGER`.
pub(super) fn int_as_written(e: Expression) -> polyglot_sql::Result<Expression> {
    let int = |t: &mut DataType| {
        if matches!(
            t,
            DataType::Int {
                length: None,
                integer_spelling: false
            }
        ) {
            *t = DataType::Custom { name: "INT".into() };
        }
    };
    transform_all(e, &|n| {
        Ok(match n {
            Expression::CreateTable(mut c) => {
                c.columns.iter_mut().for_each(|col| int(&mut col.data_type));
                Expression::CreateTable(c)
            }
            Expression::AlterTable(mut a) => {
                for action in &mut a.actions {
                    if let AlterTableAction::AddColumn { column, .. } = action {
                        int(&mut column.data_type);
                    }
                }
                Expression::AlterTable(a)
            }
            Expression::Cast(mut c) => {
                int(&mut c.to);
                Expression::Cast(c)
            }
            Expression::TryCast(mut c) => {
                int(&mut c.to);
                Expression::TryCast(c)
            }
            Expression::DataType(mut t) => {
                int(&mut t);
                Expression::DataType(t)
            }
            other => other,
        })
    })
}

/// Last target pass: the statement-level rules (see the module docs). A statement SqlRender
/// writes in a shape polyglot has no node for becomes a `Command` printed from the
/// translated nodes by the write dialect's generator.
pub(crate) fn statements(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let writer = crate::ast::polyglot_target(ctx.target, true);
    let d = Dialect::get_by_name(writer).ok_or_else(|| {
        polyglot_sql::Error::Internal(format!("dialect {writer} is not registered"))
    })?;
    let pdw = ctx.target == TargetDialect::Pdw;
    let command = |text: String| Ok(Expression::Command(Box::new(Command { this: text })));
    let table = |t: &TableRef| d.generate(&Expression::Table(Box::new(t.clone())));
    match e {
        Expression::DropTable(drop) => {
            let names = drop
                .names
                .iter()
                .map(table)
                .collect::<polyglot_sql::Result<Vec<_>>>()?
                .join(", ");
            let guarded = match (&drop.object_id_args, drop.names.as_slice()) {
                (Some(args), _) => Some(format!(
                    "IF OBJECT_ID({args}) IS NOT NULL DROP TABLE {names}"
                )),
                (None, [one]) if drop.if_exists && !pdw => Some(format!(
                    "IF OBJECT_ID({}, 'U') IS NOT NULL DROP TABLE {names}",
                    object_name(one, &names)
                )),
                _ => None,
            };
            match guarded {
                Some(text) if pdw => command(format!("{XACT_COMMIT}{text}")),
                Some(text) => command(text),
                None if pdw => command(format!(
                    "{XACT_COMMIT}{}",
                    d.generate(&Expression::DropTable(drop))?
                )),
                None => Ok(Expression::DropTable(drop)),
            }
        }
        Expression::Truncate(t) if pdw => command(format!(
            "{XACT_COMMIT}{}",
            d.generate(&Expression::Truncate(t))?
        )),
        Expression::CreateTable(ct) => create_table(*ct, ctx, &d),
        // `COMMIT` as written; polyglot prints `COMMIT TRANSACTION`.
        Expression::Commit(c)
            if c.chain.is_none() && c.this.is_none() && c.durability.is_none() =>
        {
            command("COMMIT".to_string())
        }
        Expression::CreateIndex(mut c)
            if matches!(ctx.target, TargetDialect::Pdw | TargetDialect::Synapse)
                && !c.unique
                && c.clustered.is_none() =>
        {
            if c.where_clause.is_none() && is_temp(&c.table.name) {
                let who = if pdw { "PDW" } else { "synapse" };
                return command(format!(
                    "-- {who} does not support non-clustered index on temp tables."
                ));
            }
            c.where_clause = None;
            Ok(Expression::CreateIndex(c))
        }
        other => Ok(other),
    }
}

/// `'name'` for `OBJECT_ID`, in `tempdb` for a temp table.
fn object_name(t: &TableRef, printed: &str) -> String {
    let name = if is_temp(&t.name) {
        format!("tempdb..{printed}")
    } else {
        printed.to_string()
    };
    format!("'{}'", name.replace('\'', "''"))
}

fn create_table(
    mut ct: CreateTable,
    ctx: &TransformCtx,
    d: &Dialect,
) -> polyglot_sql::Result<Expression> {
    let pdw = ctx.target == TargetDialect::Pdw;
    let command = |text: String| Ok(Expression::Command(Box::new(Command { this: text })));
    // `IF NOT EXISTS` with a column list: SQL Server's and Synapse's `IF OBJECT_ID` guard.
    if !pdw && ct.if_not_exists && ct.as_select.is_none() && !ct.columns.is_empty() {
        ct.if_not_exists = false;
        let name = d.generate(&Expression::Table(Box::new(ct.name.clone())))?;
        let guard = format!(
            "IF OBJECT_ID({}, 'U') IS NULL ",
            object_name(&ct.name, &name)
        );
        let body = create_table(ct, ctx, d)?;
        let body = match body {
            Expression::Command(c) => c.this,
            other => d.generate(&other)?,
        };
        return command(format!("{guard}{body}"));
    }
    let default = take_property(&mut ct, DEFAULT_DISTRIBUTION);
    let from_select_into = default.is_some();
    let distribution = take_property(&mut ct, DISTRIBUTION).or(default);
    let mut props = Vec::new();
    if let Some(distribution) = &distribution {
        if pdw && is_temp(&ct.name.name) {
            props.push("LOCATION = USER_DB".to_string());
        }
        props.push(format!("DISTRIBUTION = {distribution}"));
    }
    // Other written properties: spelled `name = value`, as written in T-SQL.
    props.extend(properties(&ct.with_properties));
    ct.with_properties.clear();
    let prefix = if pdw { XACT_COMMIT } else { "" };
    // SQL Server has no `CREATE TABLE … AS`: polyglot's generator writes `SELECT … INTO`.
    if props.is_empty() && (ct.as_select.is_none() || ctx.target == TargetDialect::SqlServer) {
        return if pdw {
            let text = d.generate(&Expression::CreateTable(Box::new(ct)))?;
            command(format!("{prefix}{text}"))
        } else {
            Ok(Expression::CreateTable(Box::new(ct)))
        };
    }
    let sep = if pdw && distribution.is_some() {
        "\n"
    } else {
        " "
    };
    with_clause(
        ct,
        props.join(", "),
        from_select_into && pdw,
        prefix,
        sep,
        d,
    )
}

/// `CREATE TABLE t (…)<sep>WITH (<props>)` or `CREATE TABLE t [WITH (<props>)] AS <query>`.
/// `layout`: the table comes from `SELECT … INTO`; write it in SqlRender's layout.
fn with_clause(
    mut ct: CreateTable,
    props: String,
    layout: bool,
    prefix: &str,
    sep: &str,
    d: &Dialect,
) -> polyglot_sql::Result<Expression> {
    let text = match ct.as_select.take() {
        Some(query) => {
            let name = d.generate(&Expression::Table(Box::new(ct.name.clone())))?;
            let (as_, query) = if !layout {
                (" AS ", d.generate(&query)?)
            } else if is_temp(&ct.name.name) {
                // SqlRender's temp-table rule keeps `AS` on the `WITH` line.
                (" AS\n", select_layout(&query, d)?)
            } else {
                ("\nAS\n", select_layout(&query, d)?)
            };
            let with = if props.is_empty() {
                String::new()
            } else {
                format!(" WITH ({props})")
            };
            let if_not_exists = if ct.if_not_exists {
                "IF NOT EXISTS "
            } else {
                ""
            };
            format!("CREATE TABLE {if_not_exists}{name}{with}{as_}{query}")
        }
        None => {
            let table = d.generate(&Expression::CreateTable(Box::new(ct)))?;
            format!("{table}{sep}WITH ({props})")
        }
    };
    Ok(Expression::Command(Box::new(Command {
        this: format!("{prefix}{text}"),
    })))
}

fn properties(props: &[(String, String)]) -> impl Iterator<Item = String> + '_ {
    props.iter().map(|(k, v)| {
        if v.is_empty() {
            k.clone()
        } else {
            format!("{k} = {v}")
        }
    })
}

fn take_property(ct: &mut CreateTable, name: &str) -> Option<String> {
    let i = ct
        .with_properties
        .iter()
        .position(|(k, _)| k.eq_ignore_ascii_case(name))?;
    Some(ct.with_properties.remove(i).1)
}

/// `query` as SqlRender's PDW `SELECT … INTO` patterns write it:
/// `[WITH …] SELECT\n<select list>\nFROM\n<rest>`. Falls back to one line when the printed
/// query does not split that way.
pub(super) fn select_layout(query: &Expression, d: &Dialect) -> polyglot_sql::Result<String> {
    let full = d.generate(query)?;
    let mut bare = query.clone();
    match &mut bare {
        Expression::Select(s) => s.with = None,
        Expression::Union(u) => u.with = None,
        Expression::Intersect(i) => i.with = None,
        Expression::Except(x) => x.with = None,
        _ => return Ok(full),
    }
    let body = d.generate(&bare)?;
    let Some(ctes) = full.strip_suffix(&body) else {
        return Ok(full);
    };
    let Some(first) = leftmost_select(&mut bare) else {
        return Ok(full);
    };
    let mut head = Select::new();
    head.expressions = first.expressions.clone();
    head.distinct = first.distinct;
    head.distinct_on = first.distinct_on.clone();
    head.top = first.top.clone();
    head.hint = first.hint.clone();
    let head = d.generate(&Expression::Select(Box::new(head)))?;
    let Some(items) = head.strip_prefix("SELECT ") else {
        return Ok(full);
    };
    if body == head {
        return Ok(format!("{ctes}SELECT\n{items}"));
    }
    Ok(
        match body
            .strip_prefix(&head)
            .and_then(|r| r.strip_prefix(" FROM "))
        {
            Some(rest) => format!("{ctes}SELECT\n{items}\nFROM\n{rest}"),
            None => full,
        },
    )
}

// ---------------------------------------------------------------------------------------------
// `IF <condition> <statement>`

/// Words that start the statement of an `IF` (at parenthesis depth 0).
const STATEMENT_WORDS: [&str; 20] = [
    "SELECT", "INSERT", "UPDATE", "DELETE", "MERGE", "WITH", "CREATE", "DROP", "ALTER", "TRUNCATE",
    "IF", "COMMIT", "ROLLBACK", "PRINT", "SET", "BEGIN", "EXEC", "EXECUTE", "DECLARE", "RETURN",
];

/// T-SQL family: `IF <condition> <statement>`. The condition is T-SQL already and stays as
/// written (it must parse as an expression; parentheses stay); the statement is translated by
/// `translate`, so it gets every rule a top-level statement gets, and on PDW the
/// `IF XACT_STATE() = 1 COMMIT;` it may get moves in front of the `IF`, as SqlRender does.
///
/// polyglot 0.14.4 parses `IF OBJECT_ID(…) IS NOT NULL DROP TABLE …` as a `DROP TABLE` (see
/// [`statements`]); that one is translated as usual. Any other `IF` polyglot parses is an
/// opaque node the passes cannot see into, whose generator also drops the condition's
/// parentheses, so it is split here as well. That includes `IF OBJECT_ID(…) IS NULL CREATE
/// TABLE …`, which the polyglot fork parses as a `CREATE TABLE IF NOT EXISTS`: split, the
/// guard stays exactly as written. `None`: translate as usual.
pub(crate) fn conditional<E>(
    stmt: &str,
    ctx: &TransformCtx,
    translate: impl FnOnce(&str) -> Result<String, E>,
) -> Option<Result<String, E>> {
    if !matches!(
        ctx.target,
        TargetDialect::SqlServer | TargetDialect::Pdw | TargetDialect::Synapse
    ) {
        return None;
    }
    let head = stmt.trim_start();
    if !head.get(..2).is_some_and(|w| w.eq_ignore_ascii_case("IF"))
        || head[2..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
        || matches!(
            crate::ast::parse(stmt, "tsql").as_deref(),
            Ok([Expression::DropTable(_)])
        )
    {
        return None;
    }
    let (condition, body) = split_if(stmt)?;
    Some(
        translate(body).map(|body| match body.strip_prefix(XACT_COMMIT) {
            Some(rest) if ctx.target == TargetDialect::Pdw => {
                format!("{XACT_COMMIT}IF {condition} {rest}")
            }
            _ => format!("IF {condition} {body}"),
        }),
    )
}

/// `IF <condition> <statement>` as its condition (trimmed) and statement texts: the
/// statement starts at the first [`STATEMENT_WORDS`] word outside parentheses after which
/// the condition parses as one expression.
fn split_if(stmt: &str) -> Option<(String, &str)> {
    use polyglot_sql::tokens::TokenType;
    let tokens = Dialect::get(polyglot_sql::DialectType::TSQL)
        .tokenize(stmt)
        .ok()?;
    // polyglot spans count characters; map them to byte offsets.
    let offsets: Vec<usize> = stmt
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(stmt.len()))
        .collect();
    let byte = |chars: usize| offsets.get(chars).copied();
    let mut depth = 0usize;
    for (i, t) in tokens.iter().enumerate().skip(1) {
        match t.token_type {
            TokenType::LParen => depth += 1,
            TokenType::RParen => depth = depth.saturating_sub(1),
            _ => {}
        }
        let start = byte(t.span.start)?;
        let is_word = stmt[start..].starts_with(|c: char| c.is_ascii_alphabetic());
        if i < 2 || depth > 0 || !is_word {
            continue;
        }
        if !STATEMENT_WORDS
            .iter()
            .any(|w| t.text.eq_ignore_ascii_case(w))
        {
            continue;
        }
        let cond_start = byte(tokens[0].span.end)?;
        let condition = stmt[cond_start..start].trim();
        if is_expression(condition) {
            return Some((condition.to_string(), &stmt[start..]));
        }
    }
    None
}

/// Whether `text` parses as exactly one T-SQL expression.
fn is_expression(text: &str) -> bool {
    let Ok(mut parsed) = crate::ast::parse(&format!("SELECT {text}"), "tsql") else {
        return false;
    };
    match (parsed.len(), parsed.pop()) {
        (1, Some(Expression::Select(s))) => {
            s.expressions.len() == 1
                && !matches!(&s.expressions[0], Expression::Alias(_))
                && s.from.is_none()
                && s.where_clause.is_none()
                && s.into.is_none()
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::{duck, tr};
    use crate::dialect::TargetDialect;
    use crate::engine::Engine::{Pdw, SqlServer, Synapse};

    fn ss(sql: &str) -> String {
        tr(sql, SqlServer)
    }
    fn pdw(sql: &str) -> String {
        tr(sql, Pdw)
    }
    fn syn(sql: &str) -> String {
        tr(sql, Synapse)
    }

    #[test]
    fn plain_tsql_passes_through() {
        for t in [SqlServer, Pdw, Synapse] {
            assert_eq!(
                tr("SELECT TOP 10 a, ISNULL(b, 0) FROM #t ORDER BY a", t),
                "SELECT TOP 10 a, ISNULL(b, 0) FROM #t ORDER BY a"
            );
            // `INT` and `TEXT` as written, not polyglot's `INTEGER` and `VARCHAR(MAX)`.
            assert_eq!(
                tr("SELECT CAST(a AS INT) FROM t", t),
                "SELECT CAST(a AS INT) FROM t"
            );
            assert!(tr("CREATE TABLE t (a INT, b TEXT)", t).contains("(a INT, b TEXT)"));
        }
        // No `ANALYZE` after a temp table: that is the M1 targets' rule.
        assert_eq!(ss("SELECT a INTO #x FROM t;"), "SELECT a INTO #x FROM t;");
    }

    #[test]
    fn drop_if_exists_becomes_object_id_guard() {
        for t in [SqlServer, Synapse] {
            assert_eq!(
                tr("DROP TABLE IF EXISTS #my_temp;", t),
                "IF OBJECT_ID('tempdb..#my_temp', 'U') IS NOT NULL DROP TABLE #my_temp;"
            );
            assert_eq!(
                tr("DROP TABLE IF EXISTS cdm.dbo.t", t),
                "IF OBJECT_ID('cdm.dbo.t', 'U') IS NOT NULL DROP TABLE cdm.dbo.t"
            );
            // SQL Server's own guard is written back as it came.
            assert_eq!(
                tr(
                    "IF OBJECT_ID('tempdb..#t','U') IS NOT NULL DROP TABLE #t",
                    t
                ),
                "IF OBJECT_ID('tempdb..#t','U') IS NOT NULL DROP TABLE #t"
            );
            assert_eq!(tr("DROP TABLE t", t), "DROP TABLE t");
            // Several tables: no single OBJECT_ID to test; SQL Server 2016+ syntax stays.
            assert_eq!(
                tr("DROP TABLE IF EXISTS a, b", t),
                "DROP TABLE IF EXISTS a, b"
            );
        }
        // PDW keeps `IF EXISTS` (SqlRender has no rule for it) and commits first.
        assert_eq!(
            pdw("DROP TABLE IF EXISTS t1;"),
            "IF XACT_STATE() = 1 COMMIT; DROP TABLE IF EXISTS t1;"
        );
        assert_eq!(
            pdw("IF OBJECT_ID('t','U') IS NOT NULL DROP TABLE t;"),
            "IF XACT_STATE() = 1 COMMIT; IF OBJECT_ID('t','U') IS NOT NULL DROP TABLE t;"
        );
    }

    #[test]
    fn create_if_not_exists_becomes_object_id_guard() {
        for t in [SqlServer, Synapse] {
            assert_eq!(
                tr("CREATE TABLE IF NOT EXISTS cdm.dbo.t (x INT);", t),
                "IF OBJECT_ID('cdm.dbo.t', 'U') IS NULL CREATE TABLE cdm.dbo.t (x INT);"
            );
            assert_eq!(
                tr("CREATE TABLE IF NOT EXISTS #t (x INT)", t),
                "IF OBJECT_ID('tempdb..#t', 'U') IS NULL CREATE TABLE #t (x INT)"
            );
        }
        assert_eq!(
            pdw("CREATE TABLE IF NOT EXISTS t1 (c1 INT);"),
            "IF XACT_STATE() = 1 COMMIT; CREATE TABLE IF NOT EXISTS t1 (c1 INT)\n\
             WITH (DISTRIBUTION = REPLICATE);"
        );
    }

    #[test]
    fn pdw_select_into_becomes_distributed_ctas() {
        assert_eq!(
            pdw("SELECT a INTO b FROM c WHERE a = 1;"),
            "IF XACT_STATE() = 1 COMMIT; CREATE TABLE b WITH (DISTRIBUTION = REPLICATE)\nAS\n\
             SELECT\na\nFROM\nc WHERE a = 1;"
        );
        // A temp table: `LOCATION = USER_DB`, and `AS` stays on the `WITH` line.
        assert_eq!(
            pdw("WITH cte1 AS (SELECT a FROM b) SELECT c INTO #d FROM cte1;"),
            "IF XACT_STATE() = 1 COMMIT; CREATE TABLE #d \
             WITH (LOCATION = USER_DB, DISTRIBUTION = REPLICATE) AS\n\
             WITH cte1 AS (SELECT a FROM b) SELECT\nc\nFROM\ncte1;"
        );
        // Without FROM: always REPLICATE.
        assert_eq!(
            pdw("SELECT person_id, a INTO t1;"),
            "IF XACT_STATE() = 1 COMMIT; CREATE TABLE t1 WITH (DISTRIBUTION = REPLICATE)\nAS\n\
             SELECT\nperson_id, a;"
        );
        // The whole set operation fills the table.
        assert_eq!(
            pdw("SELECT a INTO #t FROM b UNION SELECT c FROM d"),
            "IF XACT_STATE() = 1 COMMIT; CREATE TABLE #t \
             WITH (LOCATION = USER_DB, DISTRIBUTION = REPLICATE) AS\n\
             SELECT\na\nFROM\nb UNION SELECT c FROM d"
        );
        assert_eq!(
            pdw("SELECT DISTINCT TOP 10 a INTO #t FROM b ORDER BY a"),
            "IF XACT_STATE() = 1 COMMIT; CREATE TABLE #t \
             WITH (LOCATION = USER_DB, DISTRIBUTION = REPLICATE) AS\n\
             SELECT\nDISTINCT TOP 10 a\nFROM\nb ORDER BY a"
        );
        // A written CTAS gets only the commit.
        assert_eq!(
            pdw("CREATE TABLE b AS SELECT 1 AS x"),
            "IF XACT_STATE() = 1 COMMIT; CREATE TABLE b AS SELECT 1 AS x"
        );
    }

    #[test]
    fn pdw_distribution_keys() {
        let dist = |sql: &str| {
            let out = pdw(sql);
            let at = out.find("DISTRIBUTION = ").expect(&out) + 15;
            out[at..].split([')', ',']).next().unwrap().to_string()
                + if out[at..].starts_with("HASH") {
                    ")"
                } else {
                    ""
                }
        };
        assert_eq!(
            dist("SELECT a, person_id, b INTO t FROM c"),
            "HASH(person_id)"
        );
        assert_eq!(
            dist("SELECT x.a, y.person_id, b INTO t FROM c"),
            "HASH(person_id)"
        );
        assert_eq!(
            dist("SELECT c1 analysis_id, c2 INTO t FROM c"),
            "HASH(analysis_id)"
        );
        // subject_id before person_id before analysis_id, wherever they stand.
        assert_eq!(
            dist("SELECT person_id, subject_id, x INTO t FROM c"),
            "HASH(subject_id)"
        );
        // As SqlRender's `@a1 person_id, @a2`: the last item does not count.
        assert_eq!(dist("SELECT a, person_id INTO t FROM c"), "REPLICATE");
        assert_eq!(dist("SELECT person_id AS p, b INTO t FROM c"), "REPLICATE");
        // Column lists.
        assert_eq!(
            dist("CREATE TABLE t (a INT, person_id INT)"),
            "HASH(person_id)"
        );
        assert_eq!(
            dist("CREATE TABLE t ([Subject_Id] INT)"),
            "HASH(subject_id)"
        );
        assert_eq!(dist("CREATE TABLE t (x INT)"), "REPLICATE");
        // Written distributions stay (temp tables also get their location).
        assert_eq!(
            pdw("CREATE TABLE #c3 (c2 INT) WITH (DISTRIBUTION = c1);"),
            "IF XACT_STATE() = 1 COMMIT; CREATE TABLE #c3 (c2 INT)\n\
             WITH (LOCATION = USER_DB, DISTRIBUTION = c1);"
        );
        for t in [SqlServer, Synapse] {
            assert_eq!(
                tr("CREATE TABLE #c3 (c2 INT) WITH (DISTRIBUTION = c1)", t),
                "CREATE TABLE #c3 (c2 INT) WITH (DISTRIBUTION = c1)"
            );
        }
    }

    #[test]
    fn pdw_ddl_commits_open_transaction() {
        assert_eq!(
            pdw("TRUNCATE TABLE t; DELETE FROM t; drop table t;"),
            "IF XACT_STATE() = 1 COMMIT; TRUNCATE TABLE t;\nDELETE FROM t;\n\
             IF XACT_STATE() = 1 COMMIT; DROP TABLE t;"
        );
        for t in [SqlServer, Synapse] {
            assert_eq!(tr("TRUNCATE TABLE t", t), "TRUNCATE TABLE t");
        }
    }

    #[test]
    fn pdw_and_synapse_columns_types_and_indexes() {
        for (t, size, name) in [(Pdw, "1000", "PDW"), (Synapse, "8000", "synapse")] {
            let out = tr(
                "CREATE TABLE a(c1 DATETIME CONSTRAINT d1 DEFAULT GETDATE(), \
                 c2 VARCHAR(MAX) DEFAULT 'x', c3 NVARCHAR(MAX));",
                t,
            );
            assert!(
                out.contains(&format!(
                    "(c1 DATETIME, c2 VARCHAR({size}) DEFAULT 'x', c3 NVARCHAR(MAX))"
                )),
                "{out}"
            );
            assert_eq!(
                tr("CREATE INDEX c1 ON #c3 (c2);", t),
                format!("-- {name} does not support non-clustered index on temp tables.;")
            );
            assert_eq!(
                tr("CREATE INDEX idx_a ON a(c1, c2) WHERE c3 <> '';", t),
                "CREATE INDEX idx_a ON a(c1, c2);"
            );
            // Only a plain CREATE INDEX (SqlRender's patterns).
            assert_eq!(
                tr("CREATE UNIQUE INDEX i ON a(c1) WHERE c3 = 1", t),
                "CREATE UNIQUE INDEX i ON a(c1) WHERE c3 = 1"
            );
            assert_eq!(
                tr("CREATE CLUSTERED INDEX i ON #t (a)", t),
                "CREATE CLUSTERED INDEX i ON #t(a)"
            );
        }
        // SQL Server has all of these.
        assert_eq!(
            ss("CREATE TABLE a (c1 DATETIME DEFAULT GETDATE(), c2 VARCHAR(MAX))"),
            "CREATE TABLE a (c1 DATETIME DEFAULT GETDATE(), c2 VARCHAR(MAX))"
        );
        assert_eq!(
            ss("CREATE INDEX c1 ON #c3 (c2)"),
            "CREATE INDEX c1 ON #c3(c2)"
        );
    }

    #[test]
    fn synapse_iif_is_case() {
        assert_eq!(
            syn("SELECT IIF(a > b, 1, b) AS max_val FROM t"),
            "SELECT CASE WHEN a > b THEN 1 ELSE b END AS max_val FROM t"
        );
        for t in [SqlServer, Pdw] {
            assert_eq!(
                tr("SELECT IIF(a > b, 1, b) FROM t", t),
                "SELECT IIF(a > b, 1, b) FROM t"
            );
        }
    }

    #[test]
    fn dbplyr_dotted_names() {
        assert_eq!(
            ss("SELECT * FROM cdm.dbo.my_table AS cdm.dbo.my_table...1;"),
            "SELECT * FROM cdm.dbo.my_table AS cdmxdboxmy_tablexxx1;"
        );
        assert_eq!(
            ss("SELECT a AS q01...y FROM t"),
            "SELECT a AS q01xxxy FROM t"
        );
        for t in [Pdw, Synapse] {
            assert_eq!(
                tr("SELECT a AS a...1 FROM t", t),
                "SELECT a AS axxx1 FROM t"
            );
        }
        // Not in literals.
        assert_eq!(ss("SELECT 'a...1' AS x"), "SELECT 'a...1' AS x");
    }

    #[test]
    fn if_statements() {
        for t in [SqlServer, Synapse, Pdw] {
            assert_eq!(
                tr(
                    "IF OBJECT_ID(c1) IS NOT NULL IF XACT_STATE() = 1 COMMIT;",
                    t
                ),
                "IF OBJECT_ID(c1) IS NOT NULL IF XACT_STATE() = 1 COMMIT;"
            );
            assert_eq!(
                tr(
                    "IF EXISTS (SELECT 1 FROM t WHERE a = 'SELECT') SELECT 'IF' AS x",
                    t
                ),
                "IF EXISTS (SELECT 1 FROM t WHERE a = 'SELECT') SELECT 'IF' AS x"
            );
        }
        assert_eq!(
            ss("IF OBJECT_ID('tempdb..#t', 'U') IS NULL CREATE TABLE #t (a INT)"),
            "IF OBJECT_ID('tempdb..#t', 'U') IS NULL CREATE TABLE #t (a INT)"
        );
        // test-translate-pdw:26: the statement's commit moves in front of the IF.
        assert_eq!(
            pdw("IF OBJECT_ID('test.testing', 'U') IS NULL create table test.testing (id int);"),
            "IF XACT_STATE() = 1 COMMIT; IF OBJECT_ID('test.testing', 'U') IS NULL \
             CREATE TABLE test.testing (id INT)\nWITH (DISTRIBUTION = REPLICATE);"
        );
        // A parenthesised condition (which polyglot parses, as an opaque node) keeps its
        // parentheses, and the statement gets every rule a top-level one gets.
        for t in [SqlServer, Synapse, Pdw] {
            assert_eq!(
                tr("IF (SELECT COUNT(*) FROM t) > 0 SELECT a FROM b", t),
                "IF (SELECT COUNT(*) FROM t) > 0 SELECT a FROM b"
            );
            // The body is a statement (polyglot spells EXEC out as EXECUTE).
            assert_eq!(tr("IF 1 = 1 EXEC foo", t), "IF 1 = 1 EXECUTE foo");
        }
        assert_eq!(
            pdw("IF (1 = 1) SELECT a INTO #t FROM b"),
            "IF XACT_STATE() = 1 COMMIT; IF (1 = 1) CREATE TABLE #t \
             WITH (LOCATION = USER_DB, DISTRIBUTION = REPLICATE) AS\nSELECT\na\nFROM\nb"
        );
        assert_eq!(
            pdw("IF (1 = 1) CREATE TABLE t (a VARCHAR(MAX))"),
            "IF XACT_STATE() = 1 COMMIT; IF (1 = 1) CREATE TABLE t (a VARCHAR(1000))\n\
             WITH (DISTRIBUTION = REPLICATE)"
        );
        assert_eq!(
            syn("IF (1 = 1) CREATE TABLE t (a VARCHAR(MAX))"),
            "IF (1 = 1) CREATE TABLE t (a VARCHAR(8000))"
        );
        assert_eq!(
            syn("IF (1 = 1) SELECT IIF(a > 1, 1, 0) FROM t"),
            "IF (1 = 1) SELECT CASE WHEN a > 1 THEN 1 ELSE 0 END FROM t"
        );
        assert_eq!(
            ss("IF (1 = 1) SELECT a INTO #t FROM b"),
            "IF (1 = 1) SELECT a INTO #t FROM b"
        );
        assert_eq!(
            ss("IF (1 = 1) DROP TABLE IF EXISTS t"),
            "IF (1 = 1) IF OBJECT_ID('t', 'U') IS NOT NULL DROP TABLE t"
        );
        // Only the T-SQL family passes an IF through.
        let r = crate::translate(
            "IF 1 = 1 SELECT 1",
            TargetDialect::DuckDb,
            &crate::TranslateOptions::default(),
        );
        assert!(r.is_err(), "{r:?}");
        assert_eq!(duck("SELECT 1"), "SELECT 1");
    }
}
