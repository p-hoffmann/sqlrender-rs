//! Statement-level rewrites (source side).
//!
//! - `UPDATE STATISTICS s.t` → `ANALYZE s.t`
//! - `DROP INDEX [IF EXISTS] i ON s.t` → `DROP INDEX [IF EXISTS] s.i` (the index lives in the
//!   table's schema on DuckDB/PostgreSQL; IRIS keeps `ON s.t`)
//! - `PRIMARY KEY NONCLUSTERED` / `UNIQUE CLUSTERED` constraints → no clustering modifier
//! - `USE s` → `SET search_path TO s` (Snowflake, Impala and IRIS keep `USE s`; Oracle: `ALTER
//!   SESSION SET current_schema = s`)
//! - Snowflake: `UPDATE STATISTICS t` → nothing (an empty statement, see `translate`); Oracle:
//!   a comment saying `ANALYZE` should not be used
//! - Oracle: `DROP INDEX [IF EXISTS] i ON t` → `DROP INDEX [IF EXISTS] i` (SqlRender drops the
//!   table and its schema)
//! - `[WITH …] SELECT … INTO t FROM …` → `CREATE TABLE t AS [WITH …] SELECT … FROM …` (keeps
//!   `t`'s schema, which polyglot's own DuckDB rewrite drops; `#t` becomes a temp table).
//!   With the `INTO` in the first branch of a set operation (`SELECT a INTO t FROM x UNION
//!   SELECT …`), the table is created from the whole set operation. The `ANALYZE` SqlRender
//!   adds after a temp table is a separate statement (see [`super::expand`]).
//! - `CREATE [UNIQUE] [NON]CLUSTERED INDEX` → no clustering modifier; on PostgreSQL a
//!   `CLUSTERED` index is followed by `CLUSTER t USING i`, as SqlRender does (see [`cluster`]).
//!
//! [`check`] runs first and rejects input that is not a translatable statement (see there).
//!
//! `IF OBJECT_ID('t', 'U') IS NOT NULL DROP TABLE t` → `DROP TABLE IF EXISTS t` and
//! `IF OBJECT_ID('t', 'U') IS NULL CREATE TABLE t …` → `CREATE TABLE IF NOT EXISTS t …` are
//! polyglot's own tsql rewrites (the second one from the polyglot fork pinned in the workspace
//! `Cargo.toml`).

use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use polyglot_sql::expressions::{
    AlterTableAction, Analyze, Command, ConstraintModifiers, CreateTable, DropIndex, Identifier,
    Select, TableConstraint, TableRef,
};
use polyglot_sql::tokens::TokenType;
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{Dialect, DialectType, Expression};

/// First words of the commands passed to the target unchanged. polyglot keeps a statement it
/// knows but does not parse as a raw `Command`; only these pass:
///
/// - `PRINT`: diagnostic output in SQL Server scripts, which SqlRender passes through as well.
/// - `SET`: session settings (`SET NOCOUNT ON` parses as a `SET` statement; other `SET` forms
///   may become a command).
/// - `GRANT`, `REVOKE`: permissions on results tables.
/// - `VACUUM`, `ANALYZE`, `CLUSTER`: maintenance statements written for the target.
/// - `COMMENT`: `COMMENT ON TABLE/COLUMN ...`.
///
/// `UPDATE STATISTICS` is also a command; [`rewrite`] turns it into `ANALYZE`.
/// Anything else (`DELET FROM t`, `EXEC proc`, ...) is a parse error rather than raw text.
const PASSTHROUGH_COMMANDS: [&str; 8] = [
    "PRINT", "SET", "GRANT", "REVOKE", "VACUUM", "ANALYZE", "CLUSTER", "COMMENT",
];

/// Source side, first: rejects a top-level node that is not a translatable statement.
///
/// - A `Command` (statement polyglot did not parse) outside [`PASSTHROUGH_COMMANDS`].
/// - An expression with an alias written without `AS` (`TRUNCAT #t`, `my_table x`): a
///   mistyped statement keyword, not an expression fragment such as `ISNULL(a, 0)`.
pub(crate) fn check(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    match &e {
        Expression::Command(c) if !is_update_statistics(c) => {
            let word = c.this.split_whitespace().next().unwrap_or("");
            if !PASSTHROUGH_COMMANDS
                .iter()
                .any(|w| w.eq_ignore_ascii_case(word))
            {
                return Err(polyglot_sql::Error::parse(
                    format!("`{word}` is not a statement this translator supports"),
                    1,
                    1,
                    0,
                    0,
                ));
            }
        }
        Expression::Alias(a) if !a.alias_explicit_as => {
            return Err(polyglot_sql::Error::parse(
                format!(
                    "not a statement: an expression followed by `{}`",
                    a.alias.name
                ),
                1,
                1,
                0,
                0,
            ));
        }
        _ => {}
    }
    Ok(e)
}

/// Every target but the T-SQL family: why an `IF <condition> <statement>` cannot be
/// translated, if it cannot. The only `IF`s translated there are SqlRender's: `IF
/// OBJECT_ID(…) IS NOT NULL DROP TABLE …` and `IF OBJECT_ID(…) IS NULL CREATE TABLE …`, which
/// polyglot parses as `DROP TABLE IF EXISTS` / `CREATE TABLE IF NOT EXISTS` (Oracle's are
/// `oracle::conditional`'s). Any other `IF` polyglot keeps as raw text (a `Command`), which
/// would reach the output untranslated. `None`: not such an `IF` (a syntax error is reported
/// as usual).
pub(crate) fn untranslatable_if(stmt: &str, ctx: &TransformCtx) -> Option<String> {
    if matches!(
        ctx.target,
        TargetDialect::SqlServer | TargetDialect::Pdw | TargetDialect::Synapse
    ) {
        return None;
    }
    let tokens = crate::tokenize::tokenize_sql(stmt);
    if !tokens
        .first()
        .is_some_and(|t| t.text.eq_ignore_ascii_case("IF") && !t.in_quotes)
    {
        return None;
    }
    match crate::ast::parse(stmt, "ohdsi") {
        Ok(parsed)
            if matches!(
                parsed.as_slice(),
                [Expression::DropTable(_) | Expression::CreateTable(_)]
            ) =>
        {
            None
        }
        Err(_) => None,
        Ok(_) => Some(format!(
            "`IF <condition> <statement>` cannot be translated for {}: only `IF OBJECT_ID(…) \
             IS NOT NULL DROP TABLE …` and `IF OBJECT_ID(…) IS NULL CREATE TABLE …` are",
            ctx.target.name()
        )),
    }
}

/// Source side, every target but the T-SQL family: SqlRender's `.dbo.` → `.` (`cdm.dbo.person`
/// → `cdm.person`; `dbo` is SQL Server's default schema, the targets read the database name as
/// the schema). Applies to every table reference, written or parameter-led.
pub(crate) fn drop_dbo(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let table = |t: &mut TableRef| {
        if t.catalog.is_some()
            && t.schema
                .as_ref()
                .is_some_and(|s| !s.quoted && s.name.eq_ignore_ascii_case("dbo"))
        {
            t.schema = t.catalog.take();
        }
    };
    let stage = |s: &mut String| {
        while let Some(at) = s.to_ascii_lowercase().find(".dbo.") {
            s.replace_range(at..at + 5, ".");
        }
    };
    let e = super::temp_tables::rename_tables(e, &table, &|_| {}, &stage)?;
    // A column with its table's database: `cdm.dbo.person.year_of_birth` (polyglot reads
    // `cdm.dbo` as a column with `.person` and `.year_of_birth` accessed on it).
    transform_all(e, &|n| match n {
        Expression::Dot(d) => match d.this {
            Expression::Column(mut c)
                if c.table.is_some()
                    && !c.name.quoted
                    && c.name.name.eq_ignore_ascii_case("dbo") =>
            {
                c.name = d.field;
                Ok(Expression::Column(c))
            }
            this => Ok(Expression::Dot(Box::new(
                polyglot_sql::expressions::DotAccess { this, ..*d },
            ))),
        },
        other => Ok(other),
    })
}

pub(crate) fn rewrite(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let snowflake = ctx.target == TargetDialect::Snowflake;
    let oracle = ctx.target == TargetDialect::Oracle;
    let iris = ctx.target == TargetDialect::Iris;
    // Snowflake and Impala have `USE <schema>` of their own; SqlRender keeps it there and on
    // IRIS.
    let keeps_use = snowflake || ctx.target == TargetDialect::Impala || iris;
    let e = into_as_create_table(e);
    transform_all(e, &|n| match n {
        // Snowflake gathers statistics itself: SqlRender drops the statement.
        Expression::Command(c) if is_update_statistics(&c) && snowflake => {
            Ok(Expression::Command(Box::new(Command {
                this: String::new(),
            })))
        }
        // Oracle: SqlRender writes a comment instead.
        Expression::Command(c) if is_update_statistics(&c) && oracle => {
            Ok(Expression::Command(Box::new(Command {
                this: super::oracle::NO_STATISTICS.to_string(),
            })))
        }
        Expression::Command(c) if is_update_statistics(&c) => update_statistics(&ctx.statement),
        Expression::Use(u) if u.kind.is_none() && oracle => {
            Ok(Expression::Command(Box::new(Command {
                this: format!("ALTER SESSION SET current_schema = {}", identifier(&u.this)),
            })))
        }
        Expression::Use(u) if u.kind.is_none() && !keeps_use => Ok(set_search_path(&u.this)),
        // Oracle: SqlRender drops the table (`DROP INDEX @index_name ON @table;`).
        Expression::DropIndex(mut d) if oracle => {
            d.table = None;
            Ok(Expression::DropIndex(d))
        }
        // IRIS: an index is named per table, and SqlRender keeps `ON t`.
        Expression::DropIndex(d) if iris => Ok(Expression::DropIndex(d)),
        Expression::DropIndex(d) => Ok(Expression::DropIndex(Box::new(drop_index(*d)))),
        Expression::AlterTable(mut a) => {
            for action in &mut a.actions {
                if let AlterTableAction::AddConstraint(c) = action {
                    unclustered(c);
                }
            }
            Ok(Expression::AlterTable(a))
        }
        Expression::CreateTable(mut c) => {
            c.constraints.iter_mut().for_each(unclustered);
            Ok(Expression::CreateTable(c))
        }
        Expression::CreateIndex(mut c) => {
            // PostgreSQL keeps `CLUSTERED` until the target side, where [`cluster`] reads it;
            // so do Spark and IRIS, whose statement passes (`spark::statements`,
            // `iris::statements`) read it.
            let keep = (ctx.target == TargetDialect::PostgreSql
                && c.clustered.as_deref() == Some(CLUSTERED))
                || ctx.target == TargetDialect::Spark
                || iris;
            if !keep && matches!(c.clustered.as_deref(), Some(CLUSTERED | NONCLUSTERED)) {
                c.clustered = None;
            }
            Ok(Expression::CreateIndex(c))
        }
        other => Ok(other),
    })
}

const CLUSTERED: &str = "CLUSTERED";
const NONCLUSTERED: &str = "NONCLUSTERED";

/// Target side, PostgreSQL: `CREATE [UNIQUE] CLUSTERED INDEX i ON t (…)` →
/// `CREATE [UNIQUE] INDEX i ON t (…);\nCLUSTER t USING i`.
///
/// One tree cannot hold two statements, so the result is a `Command` whose text is the index
/// statement and the `CLUSTER` statement, each printed from the translated nodes by the
/// write dialect's own generator. It must be the last target pass. Other nodes are unchanged
/// (on DuckDB, [`rewrite`] has already dropped the modifier).
pub(crate) fn cluster(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let Expression::CreateIndex(mut c) = e else {
        return Ok(e);
    };
    if c.clustered.as_deref() != Some(CLUSTERED) {
        return Ok(Expression::CreateIndex(c));
    }
    c.clustered = None;
    let writer = crate::ast::polyglot_target(ctx.target, true);
    let d = Dialect::get_by_name(writer).ok_or_else(|| {
        polyglot_sql::Error::Internal(format!("dialect {writer} is not registered"))
    })?;
    let table = d.generate(&Expression::Table(Box::new(c.table.clone())))?;
    let index = d.generate(&Expression::Identifier(c.name.clone()))?;
    let create = d.generate(&Expression::CreateIndex(c))?;
    Ok(Expression::Command(Box::new(Command {
        this: format!("{create};\nCLUSTER {table} USING {index}"),
    })))
}

/// A statement `[WITH …] SELECT … INTO t …` (also with the `INTO` in the first branch of a
/// set operation) as `CREATE TABLE t AS …`; any other statement unchanged.
pub(crate) fn into_as_create_table(e: Expression) -> Expression {
    match e {
        Expression::Select(s) => select_into(*s),
        e @ (Expression::Union(_) | Expression::Intersect(_) | Expression::Except(_)) => {
            set_operation_into(e)
        }
        other => other,
    }
}

/// A top-level `SELECT … INTO t` as `CREATE TABLE t AS SELECT …`.
fn select_into(mut select: Select) -> Expression {
    match take_into(&mut select) {
        Some(target) => create_table_as(target, Expression::Select(Box::new(select))),
        None => Expression::Select(Box::new(select)),
    }
}

/// `SELECT … INTO t FROM … UNION …` (the `INTO` in the leftmost branch) as
/// `CREATE TABLE t AS SELECT … FROM … UNION …`: T-SQL fills `t` from the whole set operation.
fn set_operation_into(mut e: Expression) -> Expression {
    match leftmost_select(&mut e).and_then(take_into) {
        Some(target) => create_table_as(target, e),
        None => e,
    }
}

/// The first `SELECT` of a (possibly nested) set operation.
pub(crate) fn leftmost_select(e: &mut Expression) -> Option<&mut Select> {
    match e {
        Expression::Select(s) => Some(s),
        Expression::Union(u) => crate::stack::grow(|| leftmost_select(&mut u.left)),
        Expression::Intersect(i) => crate::stack::grow(|| leftmost_select(&mut i.left)),
        Expression::Except(x) => crate::stack::grow(|| leftmost_select(&mut x.left)),
        _ => None,
    }
}

/// Removes and returns a plain `INTO <table>` target (and whether it is `TEMPORARY`).
fn take_into(select: &mut Select) -> Option<(TableRef, bool)> {
    let plain = select.into.as_ref().is_some_and(|into| {
        !into.bulk_collect
            && into.expressions.is_empty()
            && matches!(into.this, Expression::Table(_))
    });
    if !plain {
        return None;
    }
    let into = select.into.take()?;
    let Expression::Table(table) = into.this else {
        unreachable!("checked above")
    };
    Some((*table, into.temporary))
}

fn create_table_as((name, temporary): (TableRef, bool), query: Expression) -> Expression {
    let mut ct = CreateTable::new("");
    ct.name = name;
    ct.temporary = temporary;
    ct.as_select = Some(query);
    Expression::CreateTable(Box::new(ct))
}

/// `SET search_path TO <schema>`. polyglot's `SET` statement node prints `name = value`,
/// so this is emitted as a command; the only variable part is the schema identifier.
fn set_search_path(schema: &Identifier) -> Expression {
    Expression::Command(Box::new(Command {
        this: format!("SET search_path TO {}", identifier(schema)),
    }))
}

/// `name` as written, double-quoted if it was quoted.
fn identifier(name: &Identifier) -> String {
    if name.quoted {
        format!("\"{}\"", name.name.replace('"', "\"\""))
    } else {
        name.name.clone()
    }
}

/// polyglot's T-SQL parser keeps `UPDATE STATISTICS <rest>` as an unparsed command.
fn is_update_statistics(c: &Command) -> bool {
    let mut words = c.this.split_whitespace();
    words
        .next()
        .is_some_and(|w| w.eq_ignore_ascii_case("UPDATE"))
        && words
            .next()
            .is_some_and(|w| w.eq_ignore_ascii_case("STATISTICS"))
}

/// `UPDATE STATISTICS <table>` → `ANALYZE <table>`.
///
/// The command's text is its tokens joined by spaces, which loses identifier quoting
/// (`[my schema].t` becomes `my schema . t`), so the table name is read from the statement
/// text instead: the source span from the token after `STATISTICS` to the last token before
/// any `;`. It must be exactly one table name; anything else (index lists, `WITH` options) has
/// no `ANALYZE` equivalent and is a parse error.
fn update_statistics(statement: &str) -> polyglot_sql::Result<Expression> {
    let tokens = Dialect::get(DialectType::TSQL).tokenize(statement)?;
    let words: Vec<_> = tokens
        .iter()
        .filter(|t| t.token_type != TokenType::Semicolon)
        .collect();
    let rest = match words.as_slice() {
        [update, stats, first, .., last]
            if update.text.eq_ignore_ascii_case("UPDATE")
                && stats.text.eq_ignore_ascii_case("STATISTICS") =>
        {
            Some(char_slice(statement, first.span.start, last.span.end))
        }
        [update, stats, only]
            if update.text.eq_ignore_ascii_case("UPDATE")
                && stats.text.eq_ignore_ascii_case("STATISTICS") =>
        {
            Some(char_slice(statement, only.span.start, only.span.end))
        }
        _ => None,
    };
    let table = rest.as_deref().and_then(single_table).ok_or_else(|| {
        let at = words.get(2).or(words.last()).map(|t| t.span);
        let (line, column, start, end) =
            at.map_or((1, 1, 0, 0), |s| (s.line, s.column, s.start, s.end));
        polyglot_sql::Error::parse(
            format!(
                "UPDATE STATISTICS needs exactly one table name to become ANALYZE, found `{}`",
                rest.as_deref().unwrap_or("")
            ),
            line,
            column,
            start,
            end,
        )
    })?;
    Ok(Expression::Analyze(Box::new(Analyze {
        kind: None,
        this: Some(Box::new(table)),
        options: Vec::new(),
        mode: None,
        partition: None,
        expression: None,
        properties: Vec::new(),
        columns: Vec::new(),
        tables: Vec::new(),
    })))
}

/// The characters `start..end` of `s` (polyglot spans count Unicode characters).
fn char_slice(s: &str, start: usize, end: usize) -> String {
    s.chars()
        .skip(start)
        .take(end.saturating_sub(start))
        .collect()
}

/// `text` parsed as the T-SQL table reference in `SELECT * FROM <text>`, if it is exactly one
/// table without alias, join or any other clause.
fn single_table(text: &str) -> Option<Expression> {
    if text.is_empty() {
        return None;
    }
    let mut parsed = polyglot_sql::parse_by_name(&format!("SELECT * FROM {text}"), "tsql").ok()?;
    if parsed.len() != 1 {
        return None;
    }
    let Expression::Select(select) = parsed.remove(0) else {
        return None;
    };
    let mut from = select.from?;
    let plain = select.joins.is_empty()
        && select.where_clause.is_none()
        && select.group_by.is_none()
        && select.order_by.is_none()
        && from.expressions.len() == 1;
    match from.expressions.pop() {
        Some(Expression::Table(t)) if plain && t.alias.is_none() => Some(Expression::Table(t)),
        // `@schema.t`: polyglot reads a parameter-led name as one stage reference.
        Some(Expression::StageReference(r))
            if plain && r.path.is_none() && r.file_format.is_none() && r.pattern.is_none() =>
        {
            Some(Expression::StageReference(r))
        }
        _ => None,
    }
}

/// `DROP INDEX i ON s.t` → `DROP INDEX s.i`; `DROP INDEX i ON t` → `DROP INDEX i`.
fn drop_index(mut d: DropIndex) -> DropIndex {
    if let Some(table) = d.table.take() {
        if d.name.schema.is_none() {
            d.name.schema = table.schema;
            d.name.catalog = table.catalog;
        }
    }
    d
}

/// Drops T-SQL's `CLUSTERED` / `NONCLUSTERED` modifier from a table constraint.
fn unclustered(c: &mut TableConstraint) {
    if let Some(m) = modifiers(c) {
        m.clustered = None;
    }
}

fn modifiers(c: &mut TableConstraint) -> Option<&mut ConstraintModifiers> {
    match c {
        TableConstraint::PrimaryKey { modifiers, .. }
        | TableConstraint::Unique { modifiers, .. }
        | TableConstraint::ForeignKey { modifiers, .. }
        | TableConstraint::Check { modifiers, .. } => Some(modifiers),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::{duck, pg};

    #[test]
    fn unknown_commands_are_parse_errors() {
        use crate::{translate, TargetDialect, TranslateError, TranslateOptions};
        for sql in [
            "DELET FROM t",
            "WAITFOR DELAY '00:00:01'",
            "BULK INSERT t FROM 'f'",
            "DBCC CHECKDB",
        ] {
            for target in [TargetDialect::DuckDb, TargetDialect::PostgreSql] {
                let r = translate(sql, target, &TranslateOptions::default());
                assert!(
                    matches!(r, Err(TranslateError::Parse { .. })),
                    "{sql}: {r:?}"
                );
            }
        }
    }

    #[test]
    fn allowlisted_commands_pass_through() {
        assert_eq!(duck("PRINT 'x';"), "PRINT 'x';");
        assert_eq!(pg("SET NOCOUNT ON"), "SET NOCOUNT ON");
        assert_eq!(pg("VACUUM t"), "VACUUM t");
    }

    #[test]
    fn update_statistics_becomes_analyze() {
        assert_eq!(duck("UPDATE STATISTICS s.t"), "ANALYZE s.t");
        assert_eq!(
            pg("UPDATE STATISTICS results_schema.heracles_results;"),
            "ANALYZE results_schema.heracles_results;"
        );
    }

    #[test]
    fn update_statistics_names_keep_quoting_and_lose_hash() {
        assert_eq!(pg("UPDATE STATISTICS #t;"), "ANALYZE t;");
        assert_eq!(duck("UPDATE STATISTICS #t"), "ANALYZE t");
        assert_eq!(
            pg("UPDATE STATISTICS [my schema].t"),
            "ANALYZE \"my schema\".t"
        );
        assert_eq!(duck("UPDATE STATISTICS @schema.#t;"), "ANALYZE @schema.t;");
    }

    #[test]
    fn update_statistics_without_a_plain_table_is_a_parse_error() {
        use crate::{translate, TargetDialect, TranslateError, TranslateOptions};
        for sql in [
            "UPDATE STATISTICS s.t WITH FULLSCAN",
            "UPDATE STATISTICS s.t (i)",
        ] {
            let r = translate(sql, TargetDialect::PostgreSql, &TranslateOptions::default());
            assert!(
                matches!(r, Err(TranslateError::Parse { .. })),
                "{sql}: {r:?}"
            );
        }
    }

    #[test]
    fn select_into_becomes_create_table_as() {
        assert_eq!(pg("SELECT c INTO d;"), "CREATE TABLE d AS SELECT c;");
        assert_eq!(
            pg("WITH cte1 AS (SELECT a FROM b) SELECT c INTO d FROM cte1;"),
            "CREATE TABLE d AS WITH cte1 AS (SELECT a FROM b) SELECT c FROM cte1;"
        );
        // The schema stays (polyglot's own DuckDB rewrite drops it).
        assert_eq!(
            duck("SELECT a INTO @results.t FROM b"),
            "CREATE TABLE @results.t AS SELECT a FROM b"
        );
        assert_eq!(
            pg("SELECT a INTO #t FROM b"),
            "CREATE TEMPORARY TABLE t AS SELECT a FROM b;\nANALYZE t"
        );
    }

    #[test]
    fn select_into_in_a_set_operation_creates_the_table_from_all_of_it() {
        assert_eq!(
            pg("SELECT a INTO @s.x FROM t UNION SELECT b FROM u;"),
            "CREATE TABLE @s.x AS SELECT a FROM t UNION SELECT b FROM u;"
        );
        assert_eq!(
            duck("SELECT a INTO x FROM t UNION ALL SELECT b FROM u EXCEPT SELECT c FROM v"),
            "CREATE TABLE x AS SELECT a FROM t UNION ALL SELECT b FROM u EXCEPT SELECT c FROM v"
        );
    }

    #[test]
    fn clustered_index_loses_modifier() {
        assert_eq!(
            duck("CREATE CLUSTERED INDEX i ON t (a);"),
            "CREATE INDEX i ON t(a);"
        );
        assert_eq!(
            duck("CREATE UNIQUE CLUSTERED INDEX i ON s.t (a, b)"),
            "CREATE UNIQUE INDEX i ON s.t(a, b)"
        );
        assert_eq!(
            duck("CREATE NONCLUSTERED INDEX i ON #t (a)"),
            "CREATE INDEX i ON t(a)"
        );
        assert_eq!(
            pg("CREATE NONCLUSTERED INDEX i ON t (a)"),
            "CREATE INDEX i ON t(a)"
        );
    }

    #[test]
    fn postgresql_clustered_index_also_clusters_the_table() {
        assert_eq!(
            pg("CREATE CLUSTERED INDEX i ON s.t (a);"),
            "CREATE INDEX i ON s.t(a);\nCLUSTER s.t USING i;"
        );
        assert_eq!(
            pg("CREATE UNIQUE CLUSTERED INDEX i ON #t (a)"),
            "CREATE UNIQUE INDEX i ON t(a);\nCLUSTER t USING i"
        );
    }

    #[test]
    fn use_sets_search_path() {
        assert_eq!(pg("USE vocabulary;"), "SET search_path TO vocabulary;");
        assert_eq!(duck("USE @cdm_schema"), "SET search_path TO @cdm_schema");
    }

    #[test]
    fn if_object_id_not_null_drop_becomes_drop_if_exists() {
        assert_eq!(
            duck("IF OBJECT_ID('t','U') IS NOT NULL DROP TABLE t"),
            "DROP TABLE IF EXISTS t"
        );
        assert_eq!(
            pg("IF OBJECT_ID('t','U') IS NOT NULL DROP TABLE t"),
            "DROP TABLE IF EXISTS t"
        );
    }

    /// Needs the polyglot fork: polyglot 0.14.4 cannot parse `IF ... IS NULL CREATE TABLE`.
    #[test]
    fn if_object_id_null_create_becomes_create_if_not_exists() {
        assert_eq!(
            duck("IF OBJECT_ID('t', 'U') IS NULL CREATE TABLE t (a INT)"),
            "CREATE TABLE IF NOT EXISTS t (a INT)"
        );
        assert_eq!(
            pg("IF OBJECT_ID('t','U') IS NULL BEGIN CREATE TABLE t (a INT); END"),
            "CREATE TABLE IF NOT EXISTS t (a INT)"
        );
    }

    #[test]
    fn drop_index_on_table_drops_the_on_clause() {
        assert_eq!(
            duck("DROP INDEX IF EXISTS idx_1 ON my_schema.my_table"),
            "DROP INDEX IF EXISTS my_schema.idx_1"
        );
        assert_eq!(duck("DROP INDEX idx_1 ON my_table"), "DROP INDEX idx_1");
        assert_eq!(
            pg("DROP INDEX idx_1 ON my_schema.my_table"),
            "DROP INDEX my_schema.idx_1"
        );
    }

    #[test]
    fn nonclustered_primary_key_loses_modifier() {
        assert_eq!(
            pg("ALTER TABLE cdm.m ADD CONSTRAINT xpk PRIMARY KEY NONCLUSTERED (id)"),
            "ALTER TABLE cdm.m ADD CONSTRAINT xpk PRIMARY KEY (id)"
        );
        assert_eq!(
            duck("CREATE TABLE t (id INT, CONSTRAINT xpk PRIMARY KEY NONCLUSTERED (id))"),
            "CREATE TABLE t (id INT, CONSTRAINT xpk PRIMARY KEY (id))"
        );
    }
}

#[cfg(test)]
mod dbo_tests {
    use crate::ast::transforms::test_util::tr;
    use crate::dialect::TargetDialect::*;

    /// SqlRender's `.dbo.` → `.` (`replacementPatterns.csv` rows 228, 386, 925, 1222, 1320,
    /// 1582; snowflake 1396, oracle 106), for every kind of table reference; the T-SQL family
    /// keeps `dbo`.
    #[test]
    fn dbo_schema_is_dropped() {
        let sql = "SELECT p.a, cdm.dbo.person.b FROM cdm.dbo.person p JOIN @s.dbo.o ON 1 = 1";
        for t in [
            DuckDb,
            TrexDb,
            PostgreSql,
            Redshift,
            Sqlite,
            SqliteExtended,
            Snowflake,
        ] {
            assert_eq!(
                tr(sql, t),
                "SELECT p.a, cdm.person.b FROM cdm.person AS p JOIN @s.o ON 1 = 1",
                "{t:?}"
            );
            assert_eq!(
                tr("INSERT INTO r.dbo.x SELECT 1; DROP TABLE r.dbo.x", t),
                "INSERT INTO r.x SELECT 1;\nDROP TABLE r.x",
                "{t:?}"
            );
        }
        assert_eq!(
            tr(sql, Oracle),
            "SELECT p.a, cdm.person.b FROM cdm.person p JOIN @s.o ON 1 = 1"
        );
        // Only a `dbo` schema under a database: `dbo.t` and a quoted `[dbo]` stay.
        assert_eq!(
            tr("SELECT a FROM dbo.t, x.[dbo].u", DuckDb),
            "SELECT a FROM dbo.t, x.\"dbo\".u"
        );
        for t in [SqlServer, Pdw, Synapse] {
            assert_eq!(
                tr(sql, t),
                "SELECT p.a, cdm.dbo.person.b FROM cdm.dbo.person AS p JOIN @s.dbo.o ON 1 = 1",
                "{t:?}"
            );
        }
    }
}
