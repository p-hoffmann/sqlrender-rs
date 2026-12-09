//! SqlRender's `BigQuerySparkTranslate.sparkHandleInsert`: Spark (Databricks) rejects an
//! `INSERT` that does not name every column of a Delta table, so SqlRender rewrites `INSERT INTO
//! t (columns) VALUES …` and `INSERT INTO t (columns) <query>` to supply every table column, in
//! table order, `NULL` for those not listed. It needs the table's columns, which SqlRender reads
//! with `show columns in <t>` over JDBC; here the caller supplies them, so the core does no
//! I/O. The rewrite works on the parse tree (see `ast::spark_insert`), not on SqlRender's
//! patterns.
//!
//! The input is Spark SQL, normally [`crate::translate()`]'s output for `spark`. It is split
//! into statements as [`crate::split_sql`] does; the statements are trimmed, empty ones dropped,
//! and joined with `;\n`, ending in `;` when there is more than one or the input did, as
//! SqlRender does. A statement that is not rewritten is kept exactly as written.
//!
//! Where this differs from SqlRender, which rewrites text:
//! - A statement left alone keeps its text; SqlRender collapses runs of spaces and tabs (also
//!   inside string literals) and removes every `;` from it (also inside string literals), but
//!   keeps a doubled `;;` after an `INSERT … VALUES` whose table it cannot read.
//! - Every row of a multi-row `VALUES` is rewritten; SqlRender keeps only the first.
//! - A quoted insert column (`` `a` ``) matches its table column; SqlRender gives it `NULL`.
//! - A `WITH` before the `INSERT` is kept; SqlRender drops it.
//! - A table with no columns leaves the statement alone; SqlRender writes an empty row.

use crate::error::TranslateError;
use crate::split::split_sql;
use std::panic::AssertUnwindSafe;

/// The target table of each statement [`spark_handle_insert`] would rewrite, in order, exactly
/// as written in `sql` (`results.cohort`, `` `my db`.t ``), so a caller can look its columns
/// up with `show columns in <target>` as SqlRender does. A table that appears in several
/// statements is listed each time.
pub fn spark_insert_targets(sql: &str) -> Result<Vec<String>, TranslateError> {
    crate::translate::guarded(|| {
        statements(sql)
            .iter()
            .filter_map(|s| crate::ast::spark_insert::candidate(s))
            .map(|c| c.target)
            .collect()
    })
}

/// Rewrites every `INSERT INTO t (columns) VALUES (…)` and `INSERT INTO t (columns) <query>`
/// of the Spark SQL `sql` to supply every column of `t`, in table order, `NULL` for the
/// columns not listed, as SqlRender's `sparkHandleInsert` does (see the module docs).
///
/// `columns(target)` gives the table's columns in table order for a target as
/// [`spark_insert_targets`] returns it; `None` (the lookup failed, e.g. no such table) leaves
/// that statement unchanged, as in SqlRender. Insert columns match table columns ignoring
/// case.
///
/// `VALUES` become `INSERT INTO t VALUES (…)`; a query becomes `WITH cte_wrapper (columns) AS
/// (<query>) INSERT INTO t SELECT … FROM cte_wrapper`, SqlRender's shape.
pub fn spark_handle_insert(
    sql: &str,
    columns: &dyn Fn(&str) -> Option<Vec<String>>,
) -> Result<String, TranslateError> {
    let parts = statements(sql);
    let rewrite = AssertUnwindSafe(|| {
        parts
            .iter()
            .map(|stmt| {
                let Some(c) = crate::ast::spark_insert::candidate(stmt) else {
                    return Ok(stmt.clone());
                };
                let Some(cols) = columns(&c.target) else {
                    return Ok(stmt.clone());
                };
                Ok(crate::ast::spark_insert::rewrite(c, &cols)?.unwrap_or_else(|| stmt.clone()))
            })
            .collect::<Result<Vec<String>, TranslateError>>()
    });
    let out = crate::translate::guarded(rewrite)??;
    let mut joined = out.join(";\n");
    if out.len() > 1 || sql.trim().ends_with(';') {
        joined.push(';');
    }
    Ok(joined)
}

/// The statements of `sql` ([`split_sql`]), trimmed, without empty ones.
fn statements(sql: &str) -> Vec<String> {
    split_sql(sql)
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cohort(t: &str) -> Option<Vec<String>> {
        (t == "cohort").then(|| vec!["id".to_string(), "subject_id".to_string()])
    }

    #[test]
    fn statements_are_joined_as_sqlrender_joins_them() {
        assert_eq!(spark_handle_insert("", &cohort).unwrap(), "");
        assert_eq!(
            spark_handle_insert("SELECT 1", &cohort).unwrap(),
            "SELECT 1"
        );
        assert_eq!(
            spark_handle_insert(" SELECT 1 ; ", &cohort).unwrap(),
            "SELECT 1;"
        );
        assert_eq!(
            spark_handle_insert("SELECT 1;;\n SELECT  'a;  b'", &cohort).unwrap(),
            "SELECT 1;\nSELECT  'a;  b';"
        );
    }

    #[test]
    fn a_failed_lookup_leaves_the_statement() {
        let sql = "INSERT INTO other (a) VALUES (1);\nINSERT INTO cohort (subject_id) VALUES (1);";
        assert_eq!(
            spark_handle_insert(sql, &cohort).unwrap(),
            "INSERT INTO other (a) VALUES (1);\nINSERT INTO cohort VALUES (NULL, 1);"
        );
        assert_eq!(
            spark_insert_targets(sql).unwrap(),
            vec!["other".to_string(), "cohort".to_string()]
        );
    }

    #[test]
    fn a_panicking_lookup_is_an_error() {
        let err = spark_handle_insert("INSERT INTO cohort (id) VALUES (1)", &|_| panic!("lookup"))
            .unwrap_err();
        assert!(err.to_string().contains("lookup"), "{err}");
    }
}
