//! SqlRender's `SqlTranslate.check`: warnings about table names too long for some DBMSs.
//!
//! SqlRender finds the names with two regular expressions over the SQL text; here they are
//! read from the parsed statements:
//!
//! - **Temp names**: every `#name` (SqlRender's `#[0-9a-zA-Z_]+`) of a table reference, a
//!   column qualifier or a parameter-led name (`@schema.#t`), reported with one `#` (a global
//!   `##t` as `#t`, as SqlRender's match starts at its second `#`). Warns from 55 characters
//!   with the `#`.
//! - **Table names**: the first written part of the name of a `CREATE TABLE`, `DROP TABLE` or
//!   `TRUNCATE TABLE` (SqlRender's `(create|drop|truncate)\s+table +[0-9a-zA-Z_]+`), so the
//!   schema of `s.t`, nothing for `IF [NOT] EXISTS` (SqlRender reads `if`; T-SQL's
//!   `IF OBJECT_ID(…) IS NOT NULL DROP TABLE t` still reads `t`), a quoted name, a
//!   temp name or a parameter. SqlRender's name keeps the space before it, so it warns from
//!   63 characters and the warning quotes it with that space.
//!
//! Unlike the text search, names inside string literals and comments are not read, and a
//! statement that does not parse gives no warnings.

use crate::ast::transforms::temp_tables::rename_tables;
use crate::dialect::TargetDialect;
use polyglot_sql::expressions::{Identifier, TableRef};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::Expression;
use std::cell::RefCell;

/// SqlRender's `MAX_TABLE_NAME_LENGTH` (PostgreSQL's limit).
const MAX_TABLE_NAME_LENGTH: usize = 63;
/// SqlRender's `SESSION_ID_LENGTH`.
const SESSION_ID_LENGTH: usize = 8;

/// The warnings SqlRender's `translate` gives for `sql` before translating it
/// (`SqlTranslate.check`), in SqlRender's order. `target` is not used, as in SqlRender.
pub fn translate_check(sql: &str, _target: TargetDialect) -> Vec<String> {
    let names = Names::default();
    for (stmt, _) in crate::split::split_sql_terminated(sql) {
        let (_, body) = crate::hints::extract_hints(&stmt);
        if body.trim().is_empty() {
            continue;
        }
        // A panic in the engine is a statement that does not parse.
        let parsed = crate::guarded(|| crate::ast::parse_source(&body));
        // The walks enter polyglot, and the trees are dropped here: with as much stack as
        // `guarded` gives.
        crate::stack::grow(|| {
            for e in parsed.into_iter().flatten().flatten() {
                names.collect(e);
            }
        });
    }
    let temps: Vec<String> = names
        .temps
        .into_inner()
        .into_iter()
        .filter(|t| t.len() > MAX_TABLE_NAME_LENGTH - SESSION_ID_LENGTH - 1)
        .collect();
    let tables: Vec<String> = names
        .tables
        .into_inner()
        .into_iter()
        .filter(|t| t.len() > MAX_TABLE_NAME_LENGTH)
        .collect();
    let mut warnings: Vec<String> = java_hash_set_order(temps)
        .into_iter()
        .map(|name| {
            format!(
                "Temp table name '{name}' is too long. Temp table names should be shorter than {} \
                 characters to prevent some DMBSs from throwing an error.",
                MAX_TABLE_NAME_LENGTH - SESSION_ID_LENGTH
            )
        })
        .collect();
    warnings.extend(java_hash_set_order(tables).into_iter().map(|name| {
        format!(
            "Table name '{name}' is too long. Table names should be shorter than \
             {MAX_TABLE_NAME_LENGTH} characters to prevent some DMBSs from throwing an error."
        )
    }));
    warnings
}

/// The names SqlRender's two searches find, in the order they are read.
#[derive(Default)]
struct Names {
    /// `#name`, as SqlRender's temp name match.
    temps: RefCell<Vec<String>>,
    /// `" " + name`, as SqlRender's table name match (with the space before it).
    tables: RefCell<Vec<String>>,
}

impl Names {
    fn collect(&self, e: Expression) {
        let temp = |i: &Identifier| {
            if !i.quoted {
                self.add_temp(&i.name);
            }
        };
        let table = |t: &mut TableRef| {
            for part in [&t.catalog, &t.schema].into_iter().flatten() {
                temp(part);
            }
            temp(&t.name);
        };
        let ident = |i: &mut Identifier| temp(i);
        // A parameter-led name (`@schema.#t`) is one text: its last part is the table.
        let stage = |s: &mut String| {
            let last = s.rsplit('.').next().unwrap_or_default().to_string();
            self.add_temp(&last);
        };
        let ddl = |n: Expression| {
            match &n {
                // polyglot reads `IF OBJECT_ID(…) IS [NOT] NULL CREATE/DROP TABLE t` as
                // `IF [NOT] EXISTS` with the `OBJECT_ID` arguments kept; SqlRender reads `t`.
                Expression::CreateTable(c) if !c.if_not_exists || c.object_id_args.is_some() => {
                    self.add_table(&c.name)
                }
                Expression::DropTable(d) if !d.if_exists || d.object_id_args.is_some() => {
                    if let Some(first) = d.names.first() {
                        self.add_table(first);
                    }
                }
                Expression::Truncate(t) if !t.if_exists => self.add_table(&t.table),
                _ => {}
            }
            Ok(n)
        };
        // The walks only read; the trees they give back are dropped.
        let _ = transform_all(e.clone(), &ddl);
        let _ = rename_tables(e, &table, &ident, &stage);
    }

    /// A name read where a table name can be: if it is a temp name, SqlRender's match for it
    /// (the last `#` of its leading run, then word characters).
    fn add_temp(&self, name: &str) {
        let lead = name.len() - name.trim_start_matches('#').len();
        if lead == 0 {
            return;
        }
        let word = word_prefix(&name[lead..]);
        if word.is_empty() {
            return;
        }
        let found = format!("#{word}");
        let mut temps = self.temps.borrow_mut();
        if !temps.contains(&found) {
            temps.push(found);
        }
    }

    /// The first written part of a DDL statement's table name, as SqlRender's match reads it.
    fn add_table(&self, t: &TableRef) {
        let first = t.catalog.as_ref().or(t.schema.as_ref()).unwrap_or(&t.name);
        if first.quoted {
            return;
        }
        let word = word_prefix(&first.name);
        if word.is_empty() {
            return;
        }
        let found = format!(" {word}");
        let mut tables = self.tables.borrow_mut();
        if !tables.contains(&found) {
            tables.push(found);
        }
    }
}

/// The leading `[0-9a-zA-Z_]` characters of `s`.
fn word_prefix(s: &str) -> &str {
    let end = s
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(s.len());
    &s[..end]
}

/// `names` (distinct, in insertion order) in the order a `java.util.HashSet<String>` built by
/// adding them in that order iterates them: by bucket of the final table, then by insertion.
/// Names are added in the order the tree walks read them, not in text order as SqlRender's
/// search does; that only shows for names in the same bucket. (A bucket of more than 8
/// names, which Java turns into a tree, is not modelled.)
fn java_hash_set_order(names: Vec<String>) -> Vec<String> {
    // HashMap's default capacity 16 and load factor 0.75: the table doubles past 3/4 full.
    let mut capacity: usize = 16;
    while names.len() > capacity * 3 / 4 {
        capacity *= 2;
    }
    let bucket = |s: &str| {
        let h = s
            .encode_utf16()
            .fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(i32::from(c)))
            as u32;
        ((h ^ (h >> 16)) as usize) & (capacity - 1)
    };
    let mut keyed: Vec<(usize, usize, String)> = names
        .into_iter()
        .enumerate()
        .map(|(i, s)| (bucket(&s), i, s))
        .collect();
    keyed.sort();
    keyed.into_iter().map(|(_, _, s)| s).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PG: TargetDialect = TargetDialect::PostgreSql;

    fn table_warning(name: &str) -> String {
        format!(
            "Table name ' {name}' is too long. Table names should be shorter than 63 characters \
             to prevent some DMBSs from throwing an error."
        )
    }

    fn temp_warning(name: &str) -> String {
        format!(
            "Temp table name '{name}' is too long. Temp table names should be shorter than 55 \
             characters to prevent some DMBSs from throwing an error."
        )
    }

    // Expected values recorded from SqlRender 1.20.0 (`SqlTranslate.check`).

    #[test]
    fn translate_check_long_table_name() {
        let long = format!("t{}", "a".repeat(69));
        assert_eq!(
            translate_check(&format!("CREATE TABLE {long} (a INT);"), PG),
            vec![table_warning(&long)]
        );
        // SqlRender's name includes the space before it, so 63 characters already warn.
        let d63 = "d".repeat(63);
        assert_eq!(
            translate_check(&format!("CREATE TABLE {d63} (a INT);"), PG),
            vec![table_warning(&d63)]
        );
        assert!(
            translate_check(&format!("CREATE TABLE {} (a INT);", "d".repeat(62)), PG).is_empty()
        );
        let drop = format!("DROP TABLE {long};");
        assert_eq!(translate_check(&drop, PG), vec![table_warning(&long)]);
        let truncate = format!("TRUNCATE TABLE {long};");
        assert_eq!(translate_check(&truncate, PG), vec![table_warning(&long)]);
    }

    #[test]
    fn translate_check_table_name_quirks() {
        let long = format!("t{}", "a".repeat(69));
        // SqlRender reads the word right after `TABLE`: `IF` here, the schema there.
        assert!(translate_check(&format!("DROP TABLE IF EXISTS {long};"), PG).is_empty());
        assert!(translate_check(&format!("TRUNCATE TABLE s.{long};"), PG).is_empty());
        // Only table DDL: a long name read elsewhere does not warn.
        assert!(translate_check(&format!("SELECT * FROM {long};"), PG).is_empty());
    }

    #[test]
    fn translate_check_temp_name() {
        let long = format!("#{}", "b".repeat(59));
        assert_eq!(
            translate_check(&format!("SELECT * INTO {long} FROM t;"), PG),
            vec![temp_warning(&long)]
        );
        // `#` and 54 characters warn, 53 do not.
        let e54 = format!("#{}", "e".repeat(54));
        assert_eq!(
            translate_check(&format!("SELECT * INTO {e54} FROM t;"), PG),
            vec![temp_warning(&e54)]
        );
        let e53 = format!("#{}", "e".repeat(53));
        assert!(translate_check(&format!("SELECT * INTO {e53} FROM t;"), PG).is_empty());
        // A global temp name is reported from its second `#`.
        let c60 = "c".repeat(60);
        assert_eq!(
            translate_check(&format!("SELECT * INTO ##{c60} FROM t;"), PG),
            vec![temp_warning(&format!("#{c60}"))]
        );
        // Each name once, wherever it is read.
        assert_eq!(
            translate_check(
                &format!("CREATE TABLE {long} (a INT); SELECT {long}.a FROM {long};"),
                PG
            ),
            vec![temp_warning(&long)]
        );
        assert!(translate_check("SELECT * INTO #short FROM t;", PG).is_empty());
    }

    /// OHDSI shapes, recorded from SqlRender 1.20.0.
    #[test]
    fn translate_check_ohdsi_statements() {
        let temp = format!("#{}", "a".repeat(60));
        let table = "t".repeat(64);
        let cases = [
            (
                format!("IF OBJECT_ID('tempdb..{temp}', 'U') IS NOT NULL DROP TABLE {temp};"),
                vec![temp_warning(&temp)],
            ),
            (
                format!("IF OBJECT_ID('{table}', 'U') IS NOT NULL DROP TABLE {table};"),
                vec![table_warning(&table)],
            ),
            (
                format!("IF OBJECT_ID('{table}', 'U') IS NULL CREATE TABLE {table} (a INT);"),
                vec![table_warning(&table)],
            ),
            (
                format!("INSERT INTO @s.{temp} SELECT 1;"),
                vec![temp_warning(&temp)],
            ),
            (format!("CREATE TABLE @s.{table} (a INT);"), vec![]),
            (format!("CREATE TABLE cdm.{table} (a INT);"), vec![]),
            (
                format!(
                    "CREATE TABLE {table} (a INT); --HINT DISTRIBUTE_ON_KEY(a)\nDROP TABLE {table};"
                ),
                vec![table_warning(&table)],
            ),
        ];
        for (sql, expected) in cases {
            assert_eq!(translate_check(&sql, PG), expected, "{sql}");
        }
    }

    /// A difference from SqlRender: its text search also finds a name in a string literal.
    #[test]
    fn translate_check_ignores_literals() {
        let temp = format!("#{}", "a".repeat(60));
        assert!(translate_check(&format!("SELECT '{temp}' AS x;"), PG).is_empty());
    }

    /// SqlRender returns the warnings in Java `HashSet` order: temp names first, then the
    /// others. Recorded with 20 long temp names and 20 long table names.
    #[test]
    fn translate_check_order() {
        let name = |p: &str, i: usize| format!("{p}{i}{}", "x".repeat(62));
        let sql: Vec<String> = (1..=20)
            .map(|i| {
                format!(
                    "CREATE TABLE {} (a INT); SELECT * INTO #{} FROM a;",
                    name("t", i),
                    name("u", i)
                )
            })
            .collect();
        let temp = [
            16, 8, 1, 2, 12, 4, 10, 20, 6, 14, 18, 9, 15, 7, 3, 5, 11, 13, 17, 19,
        ];
        let table = [
            15, 17, 8, 3, 1, 4, 6, 19, 13, 11, 16, 9, 18, 2, 5, 10, 7, 14, 12, 20,
        ];
        let expected: Vec<String> = temp
            .iter()
            .map(|&i| temp_warning(&format!("#{}", name("u", i))))
            .chain(table.iter().map(|&i| table_warning(&name("t", i))))
            .collect();
        assert_eq!(translate_check(&sql.join(" "), PG), expected);
    }
}
