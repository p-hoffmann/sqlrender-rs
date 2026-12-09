//! The tree side of [`crate::spark_handle_insert`]: SqlRender's `sparkHandleInsert` rewrite of
//! one Spark statement, on polyglot's parse tree.
//!
//! A statement is rewritten when it parses (as Spark) to a plain `INSERT INTO t (columns)`
//! followed by `VALUES` rows or a query: no `OVERWRITE`, `PARTITION`, `REPLACE` or other
//! clause SqlRender's pattern `INSERT INTO @@target (@@columns) …` does not match. Its target
//! is taken from the statement's tokens, exactly as written; the table's columns come from the
//! caller. The rewritten statement names every table column, in table order:
//!
//! - `INSERT INTO t (b, a) VALUES (2, 1)` becomes `INSERT INTO t VALUES (1, 2, NULL)`, for
//!   every row;
//! - `INSERT INTO t (b, a) <query>` becomes `WITH cte_wrapper (b, a) AS (<query>) INSERT INTO
//!   t SELECT a, b, NULL AS c FROM cte_wrapper` (a `WITH` already before the `INSERT` keeps
//!   its tables, `cte_wrapper` comes last).
//!
//! Insert columns match table columns ignoring case (Spark's rule; SqlRender lower-cases both),
//! quoted or not; an insert column the table does not have is left out, as in SqlRender.

use super::{complexity_guard, engine_error, ohdsi_dialect, parse, polyglot_target};
use crate::dialect::TargetDialect;
use crate::error::TranslateError;
use polyglot_sql::expressions::{
    Alias, Column, Cte, From, Identifier, Insert, Select, TableRef, With,
};
use polyglot_sql::tokens::TokenType;
use polyglot_sql::{Dialect, Expression};

/// The read dialect of the statements (SqlRender's Spark output).
const SPARK: &str = "spark";

/// The name of the CTE that holds the query of a rewritten `INSERT … <query>` (SqlRender's).
const WRAPPER: &str = "cte_wrapper";

/// A statement `sparkHandleInsert` rewrites: its `INSERT` and its target as written.
pub(crate) struct Candidate {
    insert: Box<Insert>,
    pub target: String,
}

/// The statement as a [`Candidate`]; `None` if it is not one (including SQL that does not
/// parse as Spark: SqlRender leaves what its pattern does not match unchanged).
pub(crate) fn candidate(stmt: &str) -> Option<Candidate> {
    let mut parsed = parse(stmt, SPARK).ok()?;
    if parsed.len() != 1 {
        return None;
    }
    let Some(Expression::Insert(insert)) = parsed.pop() else {
        return None;
    };
    if !plain(&insert) {
        return None;
    }
    let target = target_text(stmt)?;
    Some(Candidate { insert, target })
}

/// `INSERT INTO t (columns)` with `VALUES` rows or a query and nothing else.
fn plain(i: &Insert) -> bool {
    !i.columns.is_empty()
        && (i.values.is_empty() != i.query.is_none())
        && !i.overwrite
        && i.partition.is_empty()
        && i.directory.is_none()
        && i.returning.is_empty()
        && i.output.is_none()
        && i.on_conflict.is_none()
        && !i.if_exists
        && !i.ignore
        && i.source_alias.is_none()
        && i.alias.is_none()
        && !i.default_values
        && !i.by_name
        && i.conflict_action.is_none()
        && !i.is_replace
        && i.hint.is_none()
        && i.replace_where.is_none()
        && i.replace_using.is_empty()
        && i.source.is_none()
        && i.function_target.is_none()
        && i.partition_by.is_none()
        && i.settings.is_empty()
        && i.table.alias.is_none()
}

/// The target of the statement's `INSERT INTO [TABLE] <target> (`, as written: the source
/// text from its first token to the token before the column list's `(`.
fn target_text(stmt: &str) -> Option<String> {
    let tokens = Dialect::get_by_name(SPARK)?.tokenize(stmt).ok()?;
    let insert = tokens
        .iter()
        .position(|t| t.token_type == TokenType::Insert)?;
    let mut first = insert + 1;
    if tokens.get(first)?.token_type != TokenType::Into {
        return None;
    }
    first += 1;
    if tokens.get(first)?.token_type == TokenType::Table {
        first += 1;
    }
    let paren = (first..tokens.len()).find(|&k| tokens[k].token_type == TokenType::LParen)?;
    if paren == first {
        return None;
    }
    // Spans count characters, not bytes.
    let (start, end) = (tokens[first].span.start, tokens[paren - 1].span.end);
    Some(stmt.chars().skip(start).take(end - start).collect())
}

/// The candidate rewritten for a table with `table_columns` (in table order), as Spark SQL;
/// `None` (left unchanged): no columns, or a `VALUES` row whose length is not the column
/// list's.
pub(crate) fn rewrite(
    c: Candidate,
    table_columns: &[String],
) -> Result<Option<String>, TranslateError> {
    if table_columns.is_empty() {
        return Ok(None);
    }
    let mut insert = c.insert;
    let positions: Vec<Option<usize>> = table_columns
        .iter()
        .map(|t| {
            let t = t.to_lowercase();
            insert
                .columns
                .iter()
                .position(|c| c.name.to_lowercase() == t)
        })
        .collect();
    if let Some(query) = insert.query.take() {
        let select = positions
            .iter()
            .zip(table_columns)
            .map(|(p, name)| match p {
                Some(p) => column(insert.columns[*p].clone()),
                None => null_as(name),
            })
            .collect();
        let mut with = insert.with.take().unwrap_or_else(|| With {
            ctes: Vec::new(),
            recursive: false,
            leading_comments: Vec::new(),
            search: None,
        });
        with.ctes.push(Cte {
            alias: Identifier::new(WRAPPER),
            this: query,
            columns: std::mem::take(&mut insert.columns),
            materialized: None,
            key_expressions: Vec::new(),
            alias_first: false,
            comments: Vec::new(),
        });
        insert.with = Some(with);
        let mut s = Select::new();
        s.expressions = select;
        s.from = Some(From {
            expressions: vec![Expression::Table(Box::new(TableRef::new(WRAPPER)))],
        });
        insert.query = Some(Expression::Select(Box::new(s)));
    } else {
        let n = insert.columns.len();
        if insert.values.iter().any(|row| row.len() != n) {
            return Ok(None);
        }
        for row in &mut insert.values {
            let written = std::mem::take(row);
            *row = positions
                .iter()
                .map(|p| p.map_or_else(Expression::null, |p| written[p].clone()))
                .collect();
        }
        insert.columns.clear();
    }
    generate(&Expression::Insert(insert)).map(Some)
}

/// A column reference to `name` as written (quoted or not).
fn column(name: Identifier) -> Expression {
    Expression::Column(Box::new(Column {
        name,
        table: None,
        join_mark: false,
        trailing_comments: Vec::new(),
        span: None,
        inferred_type: None,
    }))
}

/// `NULL AS name`, for a table column the insert does not list: the name as `show columns`
/// gave it, quoted unless it is a plain identifier.
fn null_as(name: &str) -> Expression {
    let plain = name
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_alphanumeric() || c == '_');
    let alias = if plain {
        Identifier::new(name)
    } else {
        Identifier::quoted(name)
    };
    let mut a = Alias::new(Expression::null(), alias);
    a.alias_explicit_as = true;
    Expression::Alias(Box::new(a))
}

/// `e` as Spark SQL, written by the Spark profile's writer (function names keep their case)
/// under the translator's complexity limits.
fn generate(e: &Expression) -> Result<String, TranslateError> {
    ohdsi_dialect::ensure_registered().map_err(|e| engine_error(&e))?;
    let writer = polyglot_target(TargetDialect::Spark, true);
    let d = Dialect::get_by_name(writer)
        .ok_or_else(|| TranslateError::Engine(format!("dialect {writer} is not registered")))?;
    d.generate_with_overrides(e, |c| c.complexity_guard = complexity_guard())
        .map_err(|e| engine_error(&e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(sql: &str) -> Option<String> {
        candidate(sql).map(|c| c.target)
    }

    #[test]
    fn targets_are_taken_as_written() {
        assert_eq!(target("INSERT INTO t (a) VALUES (1)").as_deref(), Some("t"));
        assert_eq!(
            target("insert into Results.Cohort (a) SELECT 1").as_deref(),
            Some("Results.Cohort")
        );
        assert_eq!(
            target("INSERT INTO `my db`.t (a) VALUES (1)").as_deref(),
            Some("`my db`.t")
        );
        assert_eq!(
            target("INSERT INTO TABLE s.t (a) VALUES (1)").as_deref(),
            Some("s.t")
        );
        assert_eq!(
            target("-- c\nINSERT INTO s . t\n(a) VALUES (1)").as_deref(),
            Some("s . t")
        );
    }

    #[test]
    fn only_plain_inserts_with_a_column_list_are_candidates() {
        for sql in [
            "INSERT INTO t SELECT 1",
            "INSERT INTO t VALUES (1)",
            "INSERT OVERWRITE TABLE t (a) SELECT 1",
            "INSERT INTO t PARTITION (p = 1) (a) SELECT 1",
            "SELECT 1",
            "DELETE FROM t",
            "this is not sql",
        ] {
            assert!(candidate(sql).is_none(), "{sql}");
        }
    }

    fn rewritten(sql: &str, cols: &[&str]) -> Option<String> {
        let cols: Vec<String> = cols.iter().map(|c| c.to_string()).collect();
        rewrite(candidate(sql).unwrap(), &cols).unwrap()
    }

    #[test]
    fn values_name_every_column_in_table_order() {
        assert_eq!(
            rewritten(
                "INSERT INTO t (B, a) VALUES (2, 1), (4, 3)",
                &["a", "b", "c"]
            )
            .as_deref(),
            Some("INSERT INTO t VALUES (1, 2, NULL), (3, 4, NULL)")
        );
    }

    #[test]
    fn a_query_is_wrapped_in_a_cte() {
        assert_eq!(
            rewritten(
                "INSERT INTO t (`B`, a) SELECT x, y FROM s",
                &["a", "b", "c"]
            )
            .as_deref(),
            Some(
                "WITH cte_wrapper(`B`, a) AS (SELECT x, y FROM s) \
                 INSERT INTO t SELECT a, `B`, NULL AS c FROM cte_wrapper"
            )
        );
    }

    #[test]
    fn rows_of_the_wrong_length_and_empty_metadata_leave_the_statement() {
        assert_eq!(
            rewritten("INSERT INTO t (a, b) VALUES (1)", &["a", "b"]),
            None
        );
        assert_eq!(rewritten("INSERT INTO t (a) VALUES (1)", &[]), None);
    }
}
