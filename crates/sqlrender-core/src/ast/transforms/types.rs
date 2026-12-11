//! Data types (source side).
//!
//! - `[N]VARCHAR(MAX)` → `TEXT` (polyglot passes `VARCHAR(MAX)` through, which neither DuckDB
//!   nor PostgreSQL accepts).
//! - A string literal selected as a column of a CTE becomes `CAST('…' AS TEXT)`: PostgreSQL
//!   otherwise types such a column `unknown`. SqlRender's rule is
//!   `WITH @cte AS (SELECT @s1 '@literal' @s2)`.
//! - On PostgreSQL, DuckDB and trexdb a column declared `FLOAT` / `FLOAT(25..53)` becomes
//!   `DOUBLE PRECISION` / `DOUBLE` (SqlRender's `FLOAT` rows) and `FLOAT(1..24)` becomes
//!   `REAL`: T-SQL's `FLOAT` is an 8-byte double, while those targets read `FLOAT` without a
//!   precision as (DuckDB) or polyglot prints it as (PostgreSQL) a 4-byte `REAL`. polyglot's
//!   T-SQL type normalisation reaches the types of casts, not of column definitions (`CREATE
//!   TABLE`, `ALTER TABLE … ADD` / `ALTER COLUMN`) or of a type argument (`CONVERT(FLOAT, x,
//!   style)`), so those are widened here.

use super::build::{cast, named_type, string_value};
use crate::ast::TransformCtx;
use crate::TargetDialect;
use polyglot_sql::expressions::{AlterColumnAction, AlterTableAction, DataType, Null, With};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::Expression;

pub(crate) fn rewrite(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let column = |t: &mut DataType| {
        varchar_max(t);
        if float_is_single_by_default(ctx.target) {
            float_width(t);
        }
    };
    transform_all(e, &|n| {
        Ok(match n {
            Expression::Cast(c) if is_varchar_max(&c.to) => cast(c.this, named_type("TEXT")),
            // A type argument (`CONVERT(FLOAT, x, style)`), which polyglot's T-SQL type
            // normalisation does not reach either.
            Expression::DataType(mut t) => {
                column(&mut t);
                Expression::DataType(t)
            }
            mut def @ (Expression::CreateTable(_) | Expression::AlterTable(_)) => {
                each_column_type(&mut def, &column);
                def
            }
            Expression::Select(mut q) => {
                ctes(&mut q.with);
                Expression::Select(q)
            }
            Expression::Union(mut q) => {
                ctes(&mut q.with);
                Expression::Union(q)
            }
            Expression::Intersect(mut q) => {
                ctes(&mut q.with);
                Expression::Intersect(q)
            }
            Expression::Except(mut q) => {
                ctes(&mut q.with);
                Expression::Except(q)
            }
            Expression::Insert(mut q) => {
                ctes(&mut q.with);
                Expression::Insert(q)
            }
            Expression::Update(mut q) => {
                ctes(&mut q.with);
                Expression::Update(q)
            }
            Expression::Delete(mut q) => {
                ctes(&mut q.with);
                Expression::Delete(q)
            }
            other => other,
        })
    })
}

/// `f` applied to the type of every column `e` itself defines: the columns of a `CREATE
/// TABLE`, and those an `ALTER TABLE` adds or gives a type (`ALTER COLUMN c <type>`, and
/// polyglot's other actions that carry a column type). Shared by this pass and the read
/// dialect's `BOOLEAN` parking (`ohdsi_dialect::each_type`).
pub(crate) fn each_column_type(e: &mut Expression, f: &impl Fn(&mut DataType)) {
    match e {
        Expression::CreateTable(c) => {
            for col in &mut c.columns {
                f(&mut col.data_type);
            }
        }
        Expression::AlterTable(a) => {
            for action in &mut a.actions {
                match action {
                    AlterTableAction::AddColumn { column, .. }
                    | AlterTableAction::ModifyColumn { column, .. } => f(&mut column.data_type),
                    AlterTableAction::AlterColumn {
                        action: AlterColumnAction::SetDataType { data_type, .. },
                        ..
                    }
                    | AlterTableAction::ChangeColumn {
                        data_type: Some(data_type),
                        ..
                    } => f(data_type),
                    AlterTableAction::AddColumns { columns, .. }
                    | AlterTableAction::ReplaceColumns { columns, .. } => {
                        for column in columns {
                            f(&mut column.data_type);
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

/// `t` as T-SQL writes it, for a target whose types stay as written: polyglot's own `Int`
/// prints `INTEGER` for `INT`, `FLOAT` for `REAL` and `VARCHAR(MAX)` for `TEXT` through its
/// T-SQL generator, so those are spelled out here; `NUMERIC` and `NTEXT`, which polyglot parses
/// as `DECIMAL` and `TEXT`, keep that name. `None`: the type has no T-SQL spelling.
pub(super) fn as_written(t: &DataType) -> Option<String> {
    let len = |l: &Option<u32>| l.map(|n| format!("({n})")).unwrap_or_default();
    Some(match t {
        DataType::Custom { name } => name.clone(),
        DataType::VarChar { .. } if is_varchar_max(t) => {
            polyglot_sql::generate_data_type(t, polyglot_sql::DialectType::TSQL).ok()?
        }
        DataType::Text => "TEXT".to_string(),
        DataType::Bit { length } => format!("BIT{}", len(length)),
        DataType::Date => "DATE".to_string(),
        DataType::Boolean => "BOOLEAN".to_string(),
        DataType::TinyInt { length } => format!("TINYINT{}", len(length)),
        DataType::SmallInt { length } => format!("SMALLINT{}", len(length)),
        DataType::Int {
            length,
            integer_spelling,
        } => {
            let word = if *integer_spelling { "INTEGER" } else { "INT" };
            format!("{word}{}", len(length))
        }
        DataType::BigInt { length } => format!("BIGINT{}", len(length)),
        DataType::Float {
            real_spelling: true,
            ..
        } => "REAL".to_string(),
        DataType::Float { precision, .. } => format!("FLOAT{}", len(precision)),
        DataType::Decimal { precision, scale } => match (precision, scale) {
            (Some(p), Some(s)) => format!("DECIMAL({p},{s})"),
            (Some(p), None) => format!("DECIMAL({p})"),
            _ => "DECIMAL".to_string(),
        },
        DataType::Char { length } => format!("CHAR{}", len(length)),
        DataType::VarChar { length, .. } => format!("VARCHAR{}", len(length)),
        ty => polyglot_sql::generate_data_type(ty, polyglot_sql::DialectType::TSQL).ok()?,
    })
}

/// polyglot's T-SQL parser reads `[N]VARCHAR(MAX)` as `TEXT`, and its T-SQL normalisation
/// turns `TEXT` back into `VARCHAR(MAX)` before the target sees it; a type named `TEXT`
/// passes through.
pub(super) fn is_varchar_max(t: &DataType) -> bool {
    match t {
        DataType::Text => true,
        DataType::Custom { name } => {
            let upper = name.to_ascii_uppercase().replace(' ', "");
            upper == "VARCHAR(MAX)" || upper == "NVARCHAR(MAX)"
        }
        _ => false,
    }
}

fn varchar_max(t: &mut DataType) {
    if is_varchar_max(t) {
        *t = named_type("TEXT");
    }
}

/// Targets whose `FLOAT` column (as written or as polyglot prints T-SQL's) is 4-byte.
fn float_is_single_by_default(target: TargetDialect) -> bool {
    matches!(
        target,
        TargetDialect::PostgreSql | TargetDialect::DuckDb | TargetDialect::TrexDb
    )
}

/// A T-SQL `FLOAT[(n)]` column type as the 8-byte `DOUBLE` (no `n`, or `n` of 25 to 53) or
/// the 4-byte `REAL` (`n` of 1 to 24) it is.
fn float_width(t: &mut DataType) {
    let single = match t {
        DataType::Float {
            precision,
            real_spelling: false,
            ..
        } => precision.is_some_and(|p| p <= 24),
        _ => return,
    };
    *t = if single {
        DataType::Float {
            precision: None,
            scale: None,
            real_spelling: true,
        }
    } else {
        DataType::Double {
            precision: None,
            scale: None,
        }
    };
}

fn ctes(with: &mut Option<With>) {
    cte_literals_as(with, "TEXT");
}

/// String literals selected as columns of the CTEs of `with` become `CAST('…' AS <ty>)`
/// (SqlRender's `WITH @cte AS (SELECT @s1 '@literal' @s2)` rows).
pub(super) fn cte_literals_as(with: &mut Option<With>, ty: &str) {
    for cte in with.iter_mut().flat_map(|w| w.ctes.iter_mut()) {
        literal_columns_as(&mut cte.this, ty);
    }
}

/// String literals selected as columns of `query` (every branch of a set operation).
fn literal_columns_as(query: &mut Expression, ty: &str) {
    // One level per set operation or parenthesis.
    crate::stack::grow(|| match query {
        Expression::Select(s) => {
            for item in &mut s.expressions {
                let slot = match item {
                    Expression::Alias(a) => &mut a.this,
                    other => other,
                };
                if string_value(slot).is_some() {
                    let lit = std::mem::replace(slot, Expression::Null(Null));
                    *slot = cast(lit, named_type(ty));
                }
            }
        }
        Expression::Union(u) => {
            literal_columns_as(&mut u.left, ty);
            literal_columns_as(&mut u.right, ty);
        }
        Expression::Intersect(i) => {
            literal_columns_as(&mut i.left, ty);
            literal_columns_as(&mut i.right, ty);
        }
        Expression::Except(e) => {
            literal_columns_as(&mut e.left, ty);
            literal_columns_as(&mut e.right, ty);
        }
        Expression::Paren(p) => literal_columns_as(&mut p.this, ty),
        _ => {}
    })
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::{duck, pg};

    #[test]
    fn varchar_max_is_text() {
        assert_eq!(
            pg("SELECT CAST(a AS VARCHAR(MAX)), CAST(b AS NVARCHAR(MAX)) FROM t"),
            "SELECT CAST(a AS TEXT), CAST(b AS TEXT) FROM t"
        );
        assert_eq!(
            duck("CREATE TABLE t (a VARCHAR(MAX), b INT)"),
            "CREATE TABLE t (a TEXT, b INT)"
        );
        assert_eq!(
            pg("ALTER TABLE t ADD a NVARCHAR(MAX)"),
            "ALTER TABLE t ADD COLUMN a TEXT"
        );
    }

    #[test]
    fn cte_string_literal_columns_are_text() {
        assert_eq!(
            pg("WITH e AS (SELECT 'my literal', col1 FROM t) SELECT * FROM e"),
            "WITH e AS (SELECT CAST('my literal' AS TEXT), col1 FROM t) SELECT * FROM e"
        );
        assert_eq!(
            pg("WITH a AS (SELECT * FROM t UNION ALL SELECT 'x' AS d) INSERT INTO m SELECT * FROM a"),
            "WITH a AS (SELECT * FROM t UNION ALL SELECT CAST('x' AS TEXT) AS d) \
             INSERT INTO m SELECT * FROM a"
        );
        // Literals elsewhere stay.
        assert_eq!(
            pg("WITH e AS (SELECT a FROM t WHERE b = 'x') SELECT 'y' FROM e"),
            "WITH e AS (SELECT a FROM t WHERE b = 'x') SELECT 'y' FROM e"
        );
    }

    /// A column type changed by `ALTER TABLE … ALTER COLUMN`, and the type of a three-argument
    /// `CONVERT`, keep T-SQL's width as a column definition does.
    #[test]
    fn float_width_in_altered_columns_and_convert() {
        use crate::ast::transforms::test_util::tr;
        use crate::TargetDialect as T;
        let mut wrong = Vec::new();
        for (target, double) in [
            (T::PostgreSql, "DOUBLE PRECISION"),
            (T::DuckDb, "DOUBLE"),
            (T::TrexDb, "DOUBLE"),
        ] {
            for (sql, want, not) in [
                ("ALTER TABLE t ALTER COLUMN f FLOAT", double, "REAL"),
                ("ALTER TABLE t ALTER COLUMN f FLOAT(53)", double, "REAL"),
                ("ALTER TABLE t ALTER COLUMN f FLOAT(24)", "REAL", "DOUBLE"),
                ("SELECT CONVERT(FLOAT, x, 0) FROM t", double, "REAL"),
            ] {
                let out = tr(sql, target).to_uppercase();
                if !out.contains(want) || out.contains(not) || out.contains("FLOAT") {
                    wrong.push(format!("{target:?}: {sql}\n  got {out}"));
                }
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    }

    /// T-SQL `FLOAT` is `FLOAT(53)`, an 8-byte double; `FLOAT(1..24)` and `REAL` are 4-byte.
    /// Each target keeps that width, in SqlRender's spelling where it has one (PostgreSQL's
    /// and DuckDB's `FLOAT` / `REAL` are single precision). Pinned as they were: Redshift's
    /// `FLOAT`, Snowflake's `FLOAT` / `REAL` and BigQuery's `FLOAT64` are 8-byte whatever the
    /// precision, Oracle's `FLOAT(n)` counts binary digits, Spark's single `float` is `REAL`
    /// only (Redshift and Spark widen `REAL` / `FLOAT(24)`, which loses nothing).
    #[test]
    fn float_is_double_precision() {
        use crate::ast::transforms::test_util::tr;
        use crate::TargetDialect as T;
        let create = "CREATE TABLE #t (a FLOAT, b FLOAT(53), c REAL, d FLOAT(24))";
        let select = "SELECT CAST(x AS FLOAT) FROM t";
        let cases: &[(T, &str, &str)] = &[
            (
                T::PostgreSql,
                "CREATE TEMPORARY TABLE t (a DOUBLE PRECISION, b DOUBLE PRECISION, c REAL, d REAL)",
                "SELECT CAST(x AS DOUBLE PRECISION) FROM t",
            ),
            (
                T::DuckDb,
                "CREATE TEMPORARY TABLE t (a DOUBLE, b DOUBLE, c REAL, d REAL)",
                "SELECT CAST(x AS DOUBLE) FROM t",
            ),
            (
                T::TrexDb,
                "CREATE TEMPORARY TABLE t (a DOUBLE, b DOUBLE, c REAL, d REAL)",
                "SELECT CAST(x AS DOUBLE) FROM t",
            ),
            (
                T::Redshift,
                "CREATE TABLE #t (a FLOAT, b FLOAT, c FLOAT, d FLOAT)",
                "SELECT CAST(x AS FLOAT) FROM t",
            ),
            (
                T::Snowflake,
                "CREATE TEMP TABLE abcdefght (a FLOAT, b FLOAT(53), c REAL, d FLOAT(24))",
                "SELECT CAST(x AS FLOAT) FROM t",
            ),
            (
                T::Oracle,
                "BEGIN\n  EXECUTE IMMEDIATE 'TRUNCATE TABLE abcdefght';\n  \
                 EXECUTE IMMEDIATE 'DROP TABLE abcdefght';\nEXCEPTION\n  WHEN OTHERS THEN\n    \
                 IF SQLCODE != -942 THEN\n      RAISE;\n    END IF;\nEND;\n\
                 CREATE TABLE abcdefght (a FLOAT, b FLOAT(53), c REAL, d FLOAT(24))",
                "SELECT CAST(x AS FLOAT) FROM t",
            ),
            (
                T::Spark,
                "DROP TABLE IF EXISTS abcdefght;\nCREATE TABLE abcdefght\nUSING DELTA\nAS\nSELECT\n\
                 CAST(NULL AS DOUBLE) AS a,\n\tCAST(NULL AS DOUBLE) AS b,\n\
                 \tCAST(NULL AS float) AS c,\n\tCAST(NULL AS DOUBLE) AS d WHERE 1 = 0",
                "SELECT CAST(x AS DOUBLE) FROM t",
            ),
            (
                T::BigQuery,
                "DROP TABLE IF EXISTS abcdefght;\nCREATE TABLE abcdefght (a FLOAT64, b FLOAT64, c float64, d FLOAT64)",
                "select cast(x as float64) from t",
            ),
            (
                T::Sqlite,
                "CREATE TEMP TABLE t (a REAL, b REAL, c REAL, d REAL)",
                "SELECT CAST(x AS REAL) FROM t",
            ),
        ];
        let mut wrong = Vec::new();
        for (target, want_create, want_select) in cases {
            for (sql, want) in [(create, want_create), (select, want_select)] {
                let got = tr(sql, *target);
                if got != *want {
                    wrong.push(format!("{target:?}: {sql}\n  want {want}\n  got  {got}"));
                }
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    }

    /// `ALTER COLUMN c VARCHAR(MAX)` and `ALTER COLUMN f FLOAT NOT NULL`, each target's
    /// statement: `TEXT` where SqlRender's `VARCHAR(MAX)` row gives it (PostgreSQL, DuckDB,
    /// trexdb, Snowflake) and on SQLite, which rejects `MAX` as a length; the 8-byte float
    /// where `FLOAT` alone is 4-byte (PostgreSQL, DuckDB, trexdb). `NOT NULL` stays after the
    /// type as written, as SqlRender's PostgreSQL and DuckDB rows (`ALTER COLUMN @a TYPE @b`)
    /// keep it too, although neither database takes it there; SQLite has no `ALTER COLUMN`.
    #[test]
    fn altered_column_types() {
        use crate::ast::transforms::test_util::tr;
        use crate::TargetDialect as T;
        let text = "ALTER TABLE t ALTER COLUMN c VARCHAR(MAX)";
        let float = "ALTER TABLE t ALTER COLUMN f FLOAT NOT NULL";
        let cases: &[(T, &str, &str)] = &[
            (
                T::PostgreSql,
                "ALTER TABLE t ALTER COLUMN c SET DATA TYPE TEXT",
                "ALTER TABLE t ALTER COLUMN f SET DATA TYPE DOUBLE PRECISION NOT NULL",
            ),
            (
                T::DuckDb,
                "ALTER TABLE t ALTER COLUMN c SET DATA TYPE TEXT",
                "ALTER TABLE t ALTER COLUMN f SET DATA TYPE DOUBLE NOT NULL",
            ),
            (
                T::TrexDb,
                "ALTER TABLE t ALTER COLUMN c SET DATA TYPE TEXT",
                "ALTER TABLE t ALTER COLUMN f SET DATA TYPE DOUBLE NOT NULL",
            ),
            (
                T::Sqlite,
                "ALTER TABLE t ALTER COLUMN c SET DATA TYPE TEXT",
                "ALTER TABLE t ALTER COLUMN f SET DATA TYPE FLOAT NOT NULL",
            ),
            (
                T::Snowflake,
                "ALTER TABLE t ALTER COLUMN c SET DATA TYPE TEXT",
                "ALTER TABLE t ALTER COLUMN f SET DATA TYPE FLOAT NOT NULL",
            ),
            (
                T::SqlServer,
                "ALTER TABLE t ALTER COLUMN c VARCHAR(MAX)",
                "ALTER TABLE t ALTER COLUMN f FLOAT NOT NULL",
            ),
        ];
        let mut wrong = Vec::new();
        for (target, want_text, want_float) in cases {
            for (sql, want) in [(text, want_text), (float, want_float)] {
                let got = tr(sql, *target);
                if got != *want {
                    wrong.push(format!("{target:?}: {sql}\n  want {want}\n  got  {got}"));
                }
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    }

    /// The pass widens a bare type node, the type argument of `CONVERT(FLOAT, x, style)` as
    /// the source parses it (a call whose first argument is the type, not a cast): no other
    /// arm of the pass reaches it, so this fails without the `Expression::DataType` arm.
    #[test]
    fn type_argument_is_widened() {
        use crate::ast::transforms::test_util::ctx;
        use crate::TargetDialect as T;
        use polyglot_sql::expressions::DataType;
        use polyglot_sql::traversal::ExpressionWalk;
        use polyglot_sql::Expression;
        let parsed = crate::ast::parse_source("SELECT CONVERT(FLOAT, x, 0) FROM t")
            .unwrap()
            .remove(0);
        fn has(e: &Expression, want: fn(&DataType) -> bool) -> bool {
            e.contains(|n| matches!(n, Expression::DataType(t) if want(t)))
        }
        let float: fn(&DataType) -> bool = |t| matches!(t, DataType::Float { .. });
        let double: fn(&DataType) -> bool = |t| matches!(t, DataType::Double { .. });
        assert!(has(&parsed, float), "{parsed:?}");
        for target in [T::PostgreSql, T::DuckDb, T::TrexDb] {
            let out = super::rewrite(parsed.clone(), &ctx(target)).unwrap();
            assert!(
                has(&out, double) && !has(&out, float),
                "{target:?}: {out:?}"
            );
        }
        // Other targets keep it.
        let out = super::rewrite(parsed, &ctx(T::Snowflake)).unwrap();
        assert!(has(&out, float), "{out:?}");
    }
}
