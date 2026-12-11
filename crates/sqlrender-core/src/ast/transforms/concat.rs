//! T-SQL string concatenation with `+`.
//!
//! `a + b` is a concatenation when either operand is a string literal, a
//! `CAST(… AS [N]VARCHAR/[N]CHAR/TEXT …)`, or itself a concatenation (optionally in
//! parentheses). That is SqlRender's token rule `'x' +` / `+ 'x'` / `CAST(… AS varchar) +`,
//! applied to the parse tree, so `a + b + 'c'` is `a + b || 'c'` exactly as in SqlRender.
//!
//! Two halves, because the rule must see the T-SQL operands but the operands must still be
//! translated:
//! - [`mark`] (source side) decides on the T-SQL tree and tags each such `Add` with
//!   [`CONCAT_MARK`] in its `inferred_type`, metadata polyglot's passes carry along.
//! - [`rewrite`] (target side, after polyglot's rewrites) turns every tagged `Add` into `||`.
//!
//! A `||` node built on the source side would freeze its operands: polyglot's own T-SQL
//! transform (`transform_recursive`) does not descend into `DPipe`.
//!
//! SQLite: polyglot's tsql → SQLite normalisation types the whole statement when it has a
//! division (`cast_division_to_real`), which overwrites every `inferred_type`, the tag
//! included. So on SQLite [`shield`] (the last source pass) carries each tagged `Add` across
//! as a call named [`CONCAT_CALL`], marked as written for the target: polyglot's passes skip
//! the call but still translate its arguments, and [`rewrite`] turns it into `||` as well.
//!
//! [`replace_with_concat`] (target side; Spark, BigQuery, Impala) writes a string literal
//! holding a quote as a `CONCAT` of its pieces, as SqlRender's `StringUtils.replaceWithConcat`
//! does on those targets.

use crate::ast::TransformCtx;
use polyglot_sql::expressions::{BinaryOp, DPipe, DataType, Literal, Raw};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::Expression;

/// The `inferred_type` tag of an `Add` that is a string concatenation.
pub(super) const CONCAT_MARK: &str = "ohdsi:concat";

/// The name of the call [`shield`] makes of a tagged `Add` (`left`, `right`).
pub(super) const CONCAT_CALL: &str = "ohdsi:concat-call";

pub(crate) fn mark(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    transform_all(e, &|n| match n {
        Expression::Add(mut op) if is_stringy(&op.left) || is_stringy(&op.right) => {
            op.inferred_type = Some(DataType::Custom {
                name: CONCAT_MARK.to_string(),
            });
            Ok(Expression::Add(op))
        }
        other => Ok(other),
    })
}

/// Like every pass here it uses `transform_all`, which reaches every expression, including
/// ones the target dialect moved where `transform_recursive` does not look (such as a DuckDB
/// call's `ORDER BY`).
pub(crate) fn rewrite(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    transform_all(e, &|n| match n {
        Expression::Add(op) if is_marked(&op) => Ok(pipe(op.left, op.right)),
        Expression::Function(f) if f.name == CONCAT_CALL && f.args.len() == 2 => {
            let mut args = f.args.into_iter();
            match (args.next(), args.next()) {
                (Some(l), Some(r)) => Ok(pipe(l, r)),
                _ => unreachable!("a concatenation call has two arguments"),
            }
        }
        other => Ok(other),
    })
}

/// SQLite, last source pass: every tagged `Add` becomes a call named [`CONCAT_CALL`] (see the
/// module docs), which [`rewrite`] turns into `||`. Bottom-up, so a chain becomes nested calls
/// in the shape of the `Add`s it replaces.
pub(crate) fn shield(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    transform_all(e, &|n| match n {
        Expression::Add(op) if is_marked(&op) => {
            let op = *op;
            Ok(super::build::target_func(
                ctx.target,
                CONCAT_CALL,
                vec![op.left, op.right],
            ))
        }
        other => Ok(other),
    })
}

fn pipe(l: Expression, r: Expression) -> Expression {
    Expression::DPipe(Box::new(DPipe {
        this: Box::new(l),
        expression: Box::new(r),
        safe: None,
    }))
}

/// Target side, before any pass that prints part of the tree as text: a string literal whose
/// value holds a quote (`'it''s'`) becomes `CONCAT('it','\047','s')`, SqlRender's
/// `StringUtils.replaceWithConcat` (run after its replacement patterns on spark, bigquery and
/// impala): the value is split at each quote, each piece is written with `\` → `\\`, `"` →
/// `\042` and `/` → `\/`, and the pieces are joined by `'\047'` (the quote as an octal
/// escape). A literal without a quote is left to the generator.
///
/// SqlRender splits the literal's text at each `''`, so for a value made of quotes alone
/// (`''''`, the value `'`) it writes one `'\047'` too many; here every quote in the value is
/// one `'\047'`.
pub(crate) fn replace_with_concat(
    e: Expression,
    _ctx: &TransformCtx,
) -> polyglot_sql::Result<Expression> {
    transform_all(e, &|n| match n {
        Expression::Literal(l) => match l.as_ref() {
            Literal::String(v) if v.contains('\'') => Ok(Expression::Raw(Raw {
                sql: concat_pieces(v),
            })),
            _ => Ok(Expression::Literal(l)),
        },
        other => Ok(other),
    })
}

/// `CONCAT('<piece>','\047','<piece>',…)` for a string value holding a quote (see
/// [`replace_with_concat`]).
fn concat_pieces(value: &str) -> String {
    let pieces: Vec<String> = value
        .split('\'')
        .map(|p| {
            let escaped = p
                .replace('\\', "\\\\")
                .replace('"', "\\042")
                .replace('/', "\\/");
            format!("'{escaped}'")
        })
        .collect();
    format!("CONCAT({})", pieces.join(",'\\047',"))
}

/// `l || r` built on the source side: a tagged `+` that [`rewrite`] turns into `||`, so the
/// operands are still translated in between.
pub(super) fn concatenation(l: Expression, r: Expression) -> Expression {
    let mut op = BinaryOp::new(l, r);
    op.inferred_type = Some(DataType::Custom {
        name: CONCAT_MARK.to_string(),
    });
    Expression::Add(Box::new(op))
}

/// Whether `e` is a `+` that [`mark`] tagged as a string concatenation.
pub(super) fn is_concatenation(e: &Expression) -> bool {
    matches!(e, Expression::Add(op) if is_marked(op))
}

fn is_marked(op: &BinaryOp) -> bool {
    matches!(&op.inferred_type, Some(DataType::Custom { name }) if name == CONCAT_MARK)
}

fn is_stringy(e: &Expression) -> bool {
    match e {
        Expression::Literal(l) => matches!(l.as_ref(), Literal::String(_)),
        Expression::Cast(c) => is_string_type(&c.to),
        Expression::Add(op) => is_marked(op),
        Expression::Paren(p) => crate::stack::grow(|| is_stringy(&p.this)),
        _ => false,
    }
}

fn is_string_type(t: &DataType) -> bool {
    match t {
        DataType::VarChar { .. }
        | DataType::Char { .. }
        | DataType::Text
        | DataType::TextWithLength { .. }
        | DataType::String { .. } => true,
        DataType::Custom { name } => {
            let upper = name.to_ascii_uppercase();
            ["VARCHAR", "NVARCHAR", "CHAR", "NCHAR", "TEXT", "NTEXT"]
                .iter()
                .any(|t| upper == *t || upper.starts_with(&format!("{t}(")))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::{duck, pg};

    #[test]
    fn plus_with_string_literal_becomes_pipes() {
        assert_eq!(duck("'x' + b"), "'x' || b");
        assert_eq!(duck("a + ';b'"), "a || ';b'");
        assert_eq!(pg("a + ';('"), "a || ';('");
        assert_eq!(duck("'x' + b('x' + b)"), "'x' || b('x' || b)");
    }

    #[test]
    fn plus_with_varchar_cast_becomes_pipes() {
        assert_eq!(
            pg("SELECT CAST(a AS VARCHAR) + b FROM t"),
            "SELECT CAST(a AS VARCHAR) || b FROM t"
        );
        assert_eq!(
            pg("SELECT a + CAST(b AS NVARCHAR(10)) FROM t"),
            "SELECT a || CAST(b AS VARCHAR(10)) FROM t"
        );
    }

    #[test]
    fn chained_concatenation_converts_every_plus() {
        assert_eq!(
            pg("SELECT 'a' + b + c + (d + 'e') + f FROM t"),
            "SELECT 'a' || b || c || (d || 'e') || f FROM t"
        );
    }

    #[test]
    fn numeric_plus_stays() {
        assert_eq!(
            pg("SELECT a + 1, a + b FROM t"),
            "SELECT a + 1, a + b FROM t"
        );
        assert_eq!(
            pg("SELECT a + b + 'c' FROM t"),
            "SELECT a + b || 'c' FROM t"
        );
    }

    #[test]
    fn operands_of_a_concatenation_are_still_translated() {
        for f in [super::super::test_util::duck, super::super::test_util::pg] {
            assert_eq!(
                f("SELECT 'a' + ISNULL(b, '') FROM t"),
                "SELECT 'a' || COALESCE(b, '') FROM t"
            );
            assert_eq!(
                f("SELECT 'a' + IIF(b > 1, 'x', 'y') FROM t"),
                "SELECT 'a' || CASE WHEN b > 1 THEN 'x' ELSE 'y' END FROM t"
            );
            assert_eq!(
                f("SELECT * FROM (SELECT 'a' + ISNULL(b, '') + 'c' AS d FROM t) x"),
                "SELECT * FROM (SELECT 'a' || COALESCE(b, '') || 'c' AS d FROM t) AS x"
            );
        }
        assert_eq!(
            pg("SELECT 'a' + DATEADD(day, 1, c) FROM t"),
            "SELECT 'a' || (c + 1 * INTERVAL '1 day') FROM t"
        );
        assert_eq!(
            duck("SELECT 'a' + DATEADD(day, 1, c) FROM t"),
            "SELECT 'a' || (c + TO_DAYS(CAST(1 AS INTEGER))) FROM t"
        );
        assert_eq!(
            pg("SELECT 'a' + LEN(b) FROM t"),
            "SELECT 'a' || LENGTH(b) FROM t"
        );
    }

    /// SqlRender's `replaceWithConcat` on spark: `test-translate-spark` has no case with a
    /// quote in a literal, so the expected values are SqlRender 1.20.0's output.
    #[test]
    fn quote_in_literal_becomes_concat() {
        use crate::ast::transforms::test_util::tr;
        use crate::TargetDialect::Spark;
        assert_eq!(
            tr("SELECT 'it''s', 'x\"y/z''w' FROM t;", Spark),
            "SELECT CONCAT('it','\\047','s'), CONCAT('x\\042y\\/z','\\047','w') FROM t;"
        );
        assert_eq!(
            tr("SELECT 'it''s' + a FROM t;", Spark),
            "SELECT CONCAT('it','\\047','s') || a FROM t;"
        );
        assert_eq!(
            tr("SELECT a FROM t WHERE b LIKE 'x%';", Spark),
            "SELECT a FROM t WHERE b LIKE 'x%';"
        );
        // A quote and a backslash: SqlRender escapes the backslash inside the CONCAT.
        assert_eq!(
            tr("SELECT 'a\\b''c' FROM t;", Spark),
            "SELECT CONCAT('a\\\\b','\\047','c') FROM t;"
        );
        // Every quote of the value is one `'\047'` (SqlRender writes two for `''''`).
        assert_eq!(
            tr("SELECT '''' FROM t;", Spark),
            "SELECT CONCAT('','\\047','') FROM t;"
        );
        // Other targets keep the literal.
        assert_eq!(duck("SELECT 'it''s'"), "SELECT 'it''s'");
    }

    /// On spark, `+` is a concatenation only next to a string (SqlRender's `+ '@a'` and
    /// `'@a' +` rows); a numeric `+` stays.
    #[test]
    fn concat_plus_only_for_strings() {
        use crate::ast::transforms::test_util::tr;
        use crate::TargetDialect::Spark;
        assert_eq!(tr("SELECT 'a' + c FROM t", Spark), "SELECT 'a' || c FROM t");
        assert_eq!(tr("SELECT 1 + c FROM t", Spark), "SELECT 1 + c FROM t");
        assert_eq!(tr("SELECT a + b FROM t", Spark), "SELECT a + b FROM t");
        // BigQuery: SqlRender's `'@a' + @b FROM` / `@a + '@b'` rows write a `CONCAT`.
        use crate::TargetDialect::BigQuery;
        assert_eq!(
            tr("SELECT 'a' + c FROM t", BigQuery),
            "select CONCAT('a', c) from t"
        );
        assert_eq!(tr("SELECT 1 + c FROM t", BigQuery), "select 1 + c from t");
        assert_eq!(tr("SELECT a + b FROM t", BigQuery), "select a + b from t");
        // SqlRender writes `CONCAT('a', c + 'b' + d )`, which BigQuery rejects (`c + 'b'`).
        assert_eq!(
            tr("SELECT 'a' + c + 'b' + d FROM t", BigQuery),
            "select CONCAT('a', c, 'b', d) from t"
        );
        // Impala: SqlRender has no concatenation row, so every `+` stays `+` (Impala rejects
        // `+` on a string, as it rejects SqlRender's output).
        use crate::TargetDialect::Impala;
        assert_eq!(tr("SELECT 'a' + c FROM t", Impala), "SELECT 'a' + c FROM t");
        assert_eq!(tr("SELECT 1 + c FROM t", Impala), "SELECT 1 + c FROM t");
        assert_eq!(tr("SELECT a + b FROM t", Impala), "SELECT a + b FROM t");
        assert_eq!(
            tr("SELECT 'a' + c + 'b' + d FROM t", Impala),
            "SELECT 'a' + c + 'b' + d FROM t"
        );
    }

    /// polyglot's SQLite normalisation types the whole statement when it has a division
    /// (`cast_division_to_real`), which overwrites every `inferred_type`.
    #[test]
    fn concatenation_survives_division_on_sqlite() {
        use crate::ast::transforms::test_util::tr;
        use crate::TargetDialect::Sqlite;
        let out = tr(
            "SELECT 'x' + b AS s, CONCAT(b, 'y') AS t, a / 2 AS r FROM t",
            Sqlite,
        );
        assert!(out.contains("'x' || b"), "{out}");
        assert!(out.contains("b || 'y'"), "{out}");
        let out = tr(
            "SELECT CAST(c * 3 / 4 AS BIGINT) & 1 AS h FROM m WHERE d0 <= DATEADD(DAY, 0, d)",
            Sqlite,
        );
        assert!(out.contains("(0) || ' days'"), "{out}");
    }

    /// Every marker our SQLite passes keep in the tree (concatenations, pinned cast types)
    /// survives a division elsewhere in the statement: the output is the same with or without
    /// one more `a / 2` column.
    #[test]
    fn sqlite_output_does_not_depend_on_a_division() {
        use crate::ast::transforms::test_util::tr;
        use crate::TargetDialect::{Sqlite, SqliteExtended};
        let selects = [
            "'x' + b",
            "b + 'y' + c",
            "CONCAT(b, 'y', c)",
            "CAST(b AS VARCHAR(10)) + c",
            "DATEADD(DAY, -30, d)",
            "DATEADD(MONTH, 1, d)",
            "CAST('20200101' AS DATE)",
            "DATEFROMPARTS(y, m, 1)",
            "ISNUMERIC(b)",
            "YEAR(d)",
            "LEFT(b, 2)",
            "ROUND(a, 2)",
        ];
        let mut differ = Vec::new();
        for target in [Sqlite, SqliteExtended] {
            for s in selects {
                let plain = tr(&format!("SELECT {s} AS v FROM t"), target);
                let divided = tr(&format!("SELECT {s} AS v, a / 2 AS r FROM t"), target);
                let expected = plain.replacen(" AS v FROM t", " AS v, a / 2 AS r FROM t", 1);
                if divided != expected {
                    differ.push(format!(
                        "{s} on {}:\n  {expected}\n  {divided}",
                        target.name()
                    ));
                }
            }
        }
        assert!(differ.is_empty(), "{}", differ.join("\n"));
    }

    #[test]
    fn concatenation_inside_within_group() {
        assert_eq!(
            duck("SELECT STRING_AGG(a, ',') WITHIN GROUP (ORDER BY 'x' + b) FROM t"),
            "SELECT LISTAGG(a, ',' ORDER BY 'x' || b) FROM t"
        );
    }
}
