//! Port of SqlRender's `SqlSplit.splitSql`.

use crate::tokenize::tokenize_sql;

/// Splits a string of SQL statements into individual statements, respecting quotes,
/// brackets, comments and `BEGIN ... END` / `CASE ... END` nesting.
///
/// Deviations from Java: tokens are matched on an ASCII-lowercased copy (keeps byte offsets
/// aligned with the original), and a stray `END` with an empty nesting stack is ignored
/// instead of throwing `EmptyStackException`.
pub fn split_sql(sql: &str) -> Vec<String> {
    split_sql_terminated(sql)
        .into_iter()
        .map(|(part, _)| part)
        .collect()
}

/// [`split_sql`], also reporting for each statement whether a top-level `;` ended it.
pub(crate) fn split_sql_terminated(sql: &str) -> Vec<(String, bool)> {
    let mut parts = Vec::new();
    let tokens = tokenize_sql(&sql.to_ascii_lowercase());
    let mut nest: Vec<String> = Vec::new();
    let mut last_pop = String::new();
    let mut start = 0usize;
    let mut quote = false;
    let mut bracket = false;
    let mut quote_text = String::new();
    let n = tokens.len();
    for cursor in 0..n {
        let token = &tokens[cursor];
        let text = token.text.as_str();
        if quote {
            if text == quote_text {
                quote = false;
            }
        } else if bracket {
            if text == "]" {
                bracket = false;
            }
        } else if text == "'" || text == "\"" {
            quote = true;
            quote_text = text.to_string();
        } else if text == "[" {
            bracket = true;
        } else if text == "begin" || text == "case" {
            nest.push(text.to_string());
        } else if text == "end" && (cursor == n - 1 || tokens[cursor + 1].text != "if") {
            last_pop = nest.pop().unwrap_or_default();
        } else if nest.is_empty() && text == ";" {
            if cursor == 0 || (tokens[cursor - 1].text == "end" && last_pop == "begin") {
                // oracle: must have ; after end belonging to a begin
                parts.push((sql[tokens[start].start..token.end].to_string(), true));
            } else {
                parts.push((sql[tokens[start].start..token.end - 1].to_string(), true));
            }
            start = cursor + 1;
        }
    }
    if start < n {
        parts.push((
            sql[tokens[start].start..tokens[n - 1].end].to_string(),
            false,
        ));
    }
    parts
}
