//! Which T-SQL date constructs a target translates, and keeping the rest as written.
//!
//! The rule: `DATEADD`, `DATEDIFF`, `DATEDIFF_BIG`, `DATEPART` and `CONVERT(<string or date
//! type>, x, style)` are translated on a target only where its output is pinned by a test as
//! correct (SqlRender's rule for the target, a format checked against the target's grammar,
//! or, for Oracle's `DATEDIFF(hour | minute | second)` abbreviations, SqlRender's boundary count
//! for the full words, checked on Oracle against SQL Server). Everywhere else the call stays
//! exactly as written, so it fails when run instead of giving a wrong result.
//! `tests/date_coverage.rs` checks every date part and abbreviation and every `CONVERT` style
//! polyglot knows on every target against that rule.
//!
//! | target | translated | as written |
//! |---|---|---|
//! | sql server, pdw, synapse, sqlite extended | nothing | everything |
//! | duckdb, trexdb, postgresql, sqlite, oracle | `DATEADD` / `DATEDIFF`: year, month, day, hour, minute, second; `DATEPART`: year, month, day; `CONVERT(<string>, d, 112)` | the other parts and styles |
//! | duckdb, trexdb, postgresql, oracle | also `CONVERT(<string>, d, 101 \| 102 \| 103 \| 104 \| 105 \| 110)` (date-only formats) | |
//! | redshift | every part (SqlRender's Redshift rules spell out the abbreviations); `CONVERT` as duckdb | |
//! | spark | `DATEADD`: every part, `d`, `dd`, `m`, `mm`, `yy`, `yyyy` spelled out (SqlRender's rules); `DATEDIFF(d \| dd, …)` as `datediff(day, …)`; `DATEPART`: year, quarter, month, day, hour, minute, second, `d`, `s` as `DATE_PART('<part>', …)`; `CONVERT(VARCHAR, d, 112)` as `d` | the other `DATEADD` parts (Spark has `DATEADD` with T-SQL's full names), `DATEDIFF`s and `DATEPART`s |
//! | snowflake | `DATEPART`: year, month, day; `CONVERT` as duckdb; `DATEADD` / `DATEDIFF` with `m`, `qq`, `ww`, `n`, `ss`, `mcs` keep their call, the date part spelled out (SqlRender's rules) | the other `DATEADD`s, `DATEDIFF`s and `DATEPART`s (Snowflake has them, as SqlRender assumes) |
//! | bigquery | `DATEADD` / `DATEDIFF`: year, month, day and their abbreviations, hour, minute, second; `DATEPART`: year, month, day (SqlRender's rules) | the other parts, every `DATEDIFF_BIG` and every `CONVERT` (SqlRender has no bigquery `CONVERT` date rule) |
//! | hive | `DATEADD` / `DATEDIFF`: year, month, day and their abbreviations (SqlRender's rules); `DATEPART`: year, month, day | the other parts, every `DATEDIFF_BIG` and every `CONVERT` (SqlRender has no hive `CONVERT` date rule) |
//! | impala | as hive (SqlRender's impala rules) | as hive (SqlRender has no impala `CONVERT` date rule) |
//! | netezza | as hive (SqlRender's netezza rules); `CONVERT(VARCHAR, d, 112)` (a `VARCHAR` without a length, SqlRender's rule) | the other parts, every `DATEDIFF_BIG` and every other `CONVERT` |
//!
//! A date part is read with T-SQL's meaning (`w` and `dw` are the weekday, `y` and `dy` the day
//! of the year, `m` the month, `n` the minute). Redshift and Snowflake have `DATEADD`,
//! `DATEDIFF` and `DATEPART` of their own, where some of T-SQL's abbreviations mean something
//! else (`y` is the year, `w` the week; on Snowflake `m` is the minute) and the weekday is
//! numbered from 0: there a call with such a part is rejected, as written it would run and
//! give a different answer (except Snowflake's `DATEADD(m, …)` / `DATEDIFF(m, …)`, which
//! SqlRender spells out as `month`).
//!
//! Styles other than the ones above depend on the value's type in SQL Server (style 120 of a
//! `DATE` has no time; 121, 126 and 127 print 3 or 7 fractional digits, 126 none when they
//! are zero) or have no rule; `CONVERT(<date type>, x, style)` (parsing text) is never
//! translated: the targets' casts ignore the style.
//!
//! **Date parts as written.** polyglot respells date parts before any OHDSI pass sees them:
//! its T-SQL parser while parsing `DATEPART` (`dw` → `DAYOFWEEK`, and `w` → `WEEK`, which is
//! wrong for T-SQL), its T-SQL normalisation `DATEADD`'s (`dy` → `DAY`) even for a T-SQL
//! target. So [`protect_date_calls`] renames the calls before parsing ([`WRITTEN_MARK`]),
//! polyglot parses them as plain calls, and [`guard`] reads the date part as written and gives
//! each call its name back. [`restore_date_calls`] undoes the renaming in text that bypasses
//! the parser (an `IF` condition the T-SQL family keeps as written, a passed-through command).

use super::build::{date_part_word, verbatim, verbatim_text, VERBATIM};
use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use crate::tokenize::tokenize_sql;
use polyglot_sql::expressions::{DataType, Literal, Raw, Var};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{Dialect, DialectType, Expression};

/// Name prefix of a date call between [`protect_date_calls`] and [`guard`].
pub(super) const WRITTEN_MARK: &str = "ohdsi_written_";

/// The calls [`protect_date_calls`] renames.
const DATE_CALLS: [&str; 4] = ["DATEADD", "DATEDIFF", "DATEDIFF_BIG", "DATEPART"];

/// Text, before parsing: every call `DATEADD(`, `DATEDIFF(`, `DATEDIFF_BIG(` and `DATEPART(`
/// as `ohdsi_written_DATEADD(` (…), so polyglot keeps its date part as written. `None`: no
/// such call.
pub(crate) fn protect_date_calls(stmt: &str, _ctx: &TransformCtx) -> Option<String> {
    if !stmt.to_ascii_uppercase().contains("DATE") {
        return None;
    }
    let tokens = tokenize_sql(stmt);
    let hits: Vec<usize> = tokens
        .windows(2)
        .enumerate()
        .filter(|(i, w)| {
            DATE_CALLS.iter().any(|c| w[0].text.eq_ignore_ascii_case(c))
                && !w[0].in_quotes
                && w[1].text == "("
                // Not a qualified name (`x.DATEADD(`) or a bracketed one.
                && (*i == 0 || !matches!(tokens[i - 1].text.as_str(), "." | "["))
        })
        .map(|(_, w)| w[0].start)
        .collect();
    if hits.is_empty() {
        return None;
    }
    let mut out = stmt.to_string();
    for start in hits.into_iter().rev() {
        out.insert_str(start, WRITTEN_MARK);
    }
    Some(out)
}

/// Text after translation: the [`WRITTEN_MARK`] prefix removed where text bypassed the parser
/// (see the module docs).
pub(crate) fn restore_date_calls(sql: String) -> String {
    if sql.contains(WRITTEN_MARK) {
        sql.replace(WRITTEN_MARK, "")
    } else {
        sql
    }
}

/// The function a call is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Func {
    Add,
    Diff,
    DiffBig,
    Part,
}

impl Func {
    /// The call `name(<n arguments>)` (without [`WRITTEN_MARK`]) is.
    fn of(name: &str, n: usize) -> Option<Func> {
        Some(match (name.to_ascii_uppercase().as_str(), n) {
            ("DATEADD", 3) => Func::Add,
            ("DATEDIFF", 3) => Func::Diff,
            ("DATEDIFF_BIG", 3) => Func::DiffBig,
            ("DATEPART", 2) => Func::Part,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Func::Add => "DATEADD",
            Func::Diff => "DATEDIFF",
            Func::DiffBig => "DATEDIFF_BIG",
            Func::Part => "DATEPART",
        }
    }
}

/// T-SQL's date part for a date part word (its name or abbreviation), as its full name.
fn tsql_part(word: &str) -> Option<&'static str> {
    Some(match word {
        "year" | "yy" | "yyyy" => "year",
        "quarter" | "qq" | "q" => "quarter",
        "month" | "mm" | "m" => "month",
        "dayofyear" | "dy" | "y" => "dayofyear",
        "day" | "dd" | "d" => "day",
        "week" | "wk" | "ww" => "week",
        "weekday" | "dw" | "w" => "weekday",
        "hour" | "hh" => "hour",
        "minute" | "mi" | "n" => "minute",
        "second" | "ss" | "s" => "second",
        "millisecond" | "ms" => "millisecond",
        "microsecond" | "mcs" => "microsecond",
        "nanosecond" | "ns" => "nanosecond",
        "tzoffset" | "tz" => "tzoffset",
        "iso_week" | "isowk" | "isoww" => "iso_week",
        _ => return None,
    })
}

/// What happens to one call.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    /// The target's own passes translate it.
    Translate,
    /// It stays exactly as written.
    AsWritten,
    /// It stays as written, its date part spelled out as this full name.
    Respell(&'static str),
    /// It is an error: as written it would run on the target with another meaning.
    Reject(String),
}

/// The date parts SqlRender's `DATEADD` / `DATEDIFF` rules translate (duckdb, trexdb,
/// postgresql, sqlite, oracle).
const SQLRENDER_PARTS: [&str; 6] = ["year", "month", "day", "hour", "minute", "second"];

/// The `DATEADD` / `DATEDIFF` abbreviations SqlRender's Snowflake rules spell out.
const SNOWFLAKE_RESPELLED: [&str; 6] = ["m", "qq", "ww", "n", "ss", "mcs"];

/// The date parts SqlRender's `DATEPART` rules translate.
const SQLRENDER_DATEPART: [&str; 3] = ["year", "month", "day"];

fn translate_if(yes: bool) -> Verdict {
    if yes {
        Verdict::Translate
    } else {
        Verdict::AsWritten
    }
}

fn date_verdict(target: TargetDialect, func: Func, word: &str) -> Verdict {
    use TargetDialect as T;
    let Some(part) = tsql_part(word) else {
        // SqlRender's Redshift rule casts the count of any `DATEADD(<word>, n, d)`.
        return translate_if(target == T::Redshift);
    };
    match target {
        T::DuckDb | T::TrexDb | T::PostgreSql | T::Sqlite | T::Oracle => translate_if(match func {
            Func::Add | Func::Diff => SQLRENDER_PARTS.contains(&part),
            Func::Part => SQLRENDER_DATEPART.contains(&part),
            Func::DiffBig => false,
        }),
        T::Redshift | T::Snowflake => {
            // SqlRender's Snowflake rules spell out these `DATEADD` / `DATEDIFF` abbreviations
            // (`m` is the minute on Snowflake, the others are not Snowflake's).
            if target == T::Snowflake
                && matches!(func, Func::Add | Func::Diff)
                && SNOWFLAKE_RESPELLED.contains(&word)
            {
                return Verdict::Respell(part);
            }
            let other_meaning = match (target, word) {
                (_, "y") => Some("the year"),
                (_, "w") => Some("the week"),
                (T::Snowflake, "m") => Some("the minute"),
                _ => None,
            };
            if let Some(meaning) = other_meaning {
                return Verdict::Reject(format!(
                    "date part `{word}` ({part} in T-SQL) means {meaning} on {}; write `{part}`",
                    target.name()
                ));
            }
            if func == Func::Part && part == "weekday" {
                return Verdict::Reject(format!(
                    "DATEPART({word}, …) numbers the weekday from 0 on {} and from 1 in T-SQL",
                    target.name()
                ));
            }
            match target {
                // SqlRender's Redshift rules: every date part, abbreviations spelled out.
                T::Redshift => Verdict::Translate,
                // Snowflake has DATEADD, DATEDIFF and DATEPART; SqlRender respells only these.
                _ => translate_if(func == Func::Part && SQLRENDER_DATEPART.contains(&part)),
            }
        }
        // SqlRender's spark rules: `DATEADD` with any date part (they respell `d`, `dd`, `m`,
        // `mm`, `yy`, `yyyy`, cast a `_date` column's result and drop a count's `.0`, see
        // `spark`), `DATEDIFF` with `d` and `dd`, and `DATEPART` for the words Spark's
        // `DATE_PART` reads with T-SQL's meaning (`DATE_PART('m', …)` is the minute there, `'y'`
        // the year, `'w'` and `'week'` the ISO week).
        T::Spark => translate_if(match func {
            Func::Add => true,
            Func::Diff => matches!(word, "d" | "dd"),
            Func::Part => SPARK_DATEPART.contains(&word),
            Func::DiffBig => false,
        }),
        // SqlRender's bigquery rules: `DATEADD` / `DATEDIFF` with the day, month and year
        // and their abbreviations, and with `hour`, `minute`, `second` as written; `DATEPART`
        // with `year`, `month`, `day` as written.
        T::BigQuery => translate_if(match func {
            Func::Add | Func::Diff => BIGQUERY_PARTS.contains(&word),
            Func::Part => SQLRENDER_DATEPART.contains(&word),
            Func::DiffBig => false,
        }),
        // SqlRender's hive, impala and netezza rules: `DATEADD` / `DATEDIFF` with the day,
        // month and year and their abbreviations; `DATEPART` with `year`, `month`, `day` as
        // written (see `hive`: SqlRender's hive `DATEPART` rows lose the date, ours keep it).
        T::Hive | T::Impala | T::Netezza => translate_if(match func {
            Func::Add | Func::Diff => HIVE_PARTS.contains(&word),
            Func::Part => SQLRENDER_DATEPART.contains(&word),
            Func::DiffBig => false,
        }),
        _ => Verdict::AsWritten,
    }
}

/// The `DATEADD` / `DATEDIFF` words translated on hive, impala and netezza (as written).
const HIVE_PARTS: [&str; 9] = ["year", "yy", "yyyy", "month", "mm", "m", "day", "dd", "d"];

/// The `DATEADD` / `DATEDIFF` words translated on bigquery (as written).
const BIGQUERY_PARTS: [&str; 12] = [
    "year", "yy", "yyyy", "month", "mm", "m", "day", "dd", "d", "hour", "minute", "second",
];

/// The `DATEPART` words translated on spark (as written): T-SQL's full names that mean the
/// same in Spark's `DATE_PART`, and `d` / `s`, which Spark reads as the day / second too.
const SPARK_DATEPART: [&str; 9] = [
    "year", "quarter", "month", "day", "hour", "minute", "second", "d", "s",
];

/// What a `CONVERT`'s target type is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TypeClass {
    String,
    DateTime,
    Other,
}

/// The type's T-SQL spelling (`VARCHAR(10)`), if it is a type.
fn tsql_type(e: &Expression) -> Option<String> {
    match e {
        Expression::DataType(t) => polyglot_sql::generate_data_type(t, DialectType::TSQL).ok(),
        _ => None,
    }
}

fn type_class(e: &Expression) -> TypeClass {
    let Some(text) = tsql_type(e) else {
        return TypeClass::Other;
    };
    let word: String = text
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_uppercase();
    match word.as_str() {
        "VARCHAR" | "NVARCHAR" | "CHAR" | "NCHAR" | "TEXT" | "NTEXT" => TypeClass::String,
        "DATE" | "DATETIME" | "DATETIME2" | "SMALLDATETIME" | "DATETIMEOFFSET" | "TIME" => {
            TypeClass::DateTime
        }
        _ => TypeClass::Other,
    }
}

/// `CONVERT(<string type>, d, style)` styles translated on every target that formats dates:
/// SqlRender's 112 and the date-only formats (the same text whatever the value's type).
const DATE_ONLY_STYLES: [&str; 6] = ["101", "102", "103", "104", "105", "110"];

fn convert_verdict(target: TargetDialect, class: TypeClass, style: Option<&str>) -> Verdict {
    use TargetDialect as T;
    let (TypeClass::String, Some(style)) = (class, style) else {
        return Verdict::AsWritten;
    };
    if matches!(target, T::Spark | T::Netezza) {
        // SqlRender's spark and netezza rules, `CONVERT(VARCHAR, d, 112)` → `d` /
        // `TO_CHAR(d, 'YYYYMMDD')` (see `guard`).
        return translate_if(style == "112");
    }
    let formats = matches!(
        target,
        T::DuckDb | T::TrexDb | T::PostgreSql | T::Redshift | T::Snowflake | T::Oracle
    );
    if (style == "112" && (formats || target == T::Sqlite))
        || (formats && DATE_ONLY_STYLES.contains(&style))
    {
        Verdict::Translate
    } else {
        Verdict::AsWritten
    }
}

fn number_text(e: &Expression) -> Option<&str> {
    match e {
        Expression::Literal(l) => match l.as_ref() {
            Literal::Number(n) => Some(n.as_str()),
            _ => None,
        },
        _ => None,
    }
}

fn reject(message: String) -> polyglot_sql::Error {
    polyglot_sql::Error::parse(message, 1, 1, 0, 0)
}

/// Source side (pre-target on the T-SQL family), before every pass that translates dates:
/// applies the rule of the module docs to every date call. A call the target translates is
/// left to its passes (a `DATEPART` as the `DATE_PART` polyglot's parser makes, with T-SQL's
/// full date part name; on Redshift, with the date part as written for SqlRender's rules); any
/// other becomes a [`verbatim`] call; a rejected one is an error.
pub(crate) fn guard(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let target = ctx.target;
    transform_all(e, &|n| {
        let Expression::Function(mut f) = n else {
            return Ok(n);
        };
        if f.name.eq_ignore_ascii_case("CONVERT") && f.args.len() == 3 {
            let class = type_class(&f.args[0]);
            if class == TypeClass::Other {
                return Ok(Expression::Function(f));
            }
            // Spark and Netezza: SqlRender's rule is for a `VARCHAR` without a length only.
            let plain_varchar = matches!(
                &f.args[0],
                Expression::DataType(DataType::VarChar { length: None, .. })
            );
            let only_plain = matches!(target, TargetDialect::Spark | TargetDialect::Netezza);
            let verdict = if only_plain && !plain_varchar {
                Verdict::AsWritten
            } else {
                convert_verdict(target, class, number_text(&f.args[2]))
            };
            return Ok(match verdict {
                Verdict::Translate => Expression::Function(f),
                _ => {
                    let mut args = std::mem::take(&mut f.args);
                    if let Some(this) = tsql_type(&args[0]) {
                        args[0] = Expression::Var(Box::new(Var { this }));
                    }
                    verbatim(target, &f.name, args)
                }
            });
        }
        // The name as written, without the mark (see the module docs).
        let written = match f.name.get(..WRITTEN_MARK.len()) {
            Some(head) if head.eq_ignore_ascii_case(WRITTEN_MARK) => {
                f.name[WRITTEN_MARK.len()..].to_string()
            }
            _ => f.name.clone(),
        };
        let Some(func) = Func::of(&written, f.args.len()) else {
            f.name = written;
            return Ok(Expression::Function(f));
        };
        let word = date_part_word(&f.args[0]);
        let verdict = word
            .as_deref()
            .map_or(Verdict::AsWritten, |w| date_verdict(target, func, w));
        let mut args = std::mem::take(&mut f.args);
        match verdict {
            Verdict::Reject(message) => Err(reject(message)),
            Verdict::AsWritten => {
                if let Some(w) = written_word(&args[0]) {
                    args[0] = w;
                }
                Ok(verbatim(target, &written, args))
            }
            Verdict::Respell(part) => {
                args[0] = Expression::Var(Box::new(Var {
                    this: part.to_string(),
                }));
                Ok(verbatim(target, &written, args))
            }
            Verdict::Translate => {
                // As polyglot's parser would have read it: the date part a `Var`; `DATEPART`
                // as `DATE_PART` with T-SQL's full date part name (on Redshift as written,
                // for SqlRender's rules).
                let word = word.unwrap_or_default();
                let part = match func {
                    Func::Part
                        if !matches!(target, TargetDialect::Redshift | TargetDialect::Spark) =>
                    {
                        tsql_part(&word).unwrap_or_default().to_string()
                    }
                    _ => written_word(&args[0])
                        .and_then(|w| match w {
                            Expression::Var(v) => Some(v.this),
                            _ => None,
                        })
                        .unwrap_or(word),
                };
                args[0] = Expression::Var(Box::new(Var { this: part }));
                f.name = match func {
                    Func::Part => "DATE_PART".to_string(),
                    other => other.name().to_string(),
                };
                f.args = args;
                Ok(Expression::Function(f))
            }
        }
    })
}

/// A date part argument as written (`dd`, `DAY`): a bare word, not a column.
fn written_word(e: &Expression) -> Option<Expression> {
    let this = match e {
        Expression::Var(v) => v.this.clone(),
        Expression::Column(c) if c.table.is_none() && !c.name.quoted => c.name.name.clone(),
        Expression::Identifier(i) if !i.quoted => i.name.clone(),
        _ => return None,
    };
    Some(Expression::Var(Box::new(Var { this })))
}

/// Target side, before the last pass (the statement passes generate text): every
/// [`verbatim`] call as its text. Redshift does this in `redshift::spelling`.
pub(crate) fn as_written(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let writer = crate::ast::polyglot_target(ctx.target, true);
    let d = Dialect::get_by_name(writer).ok_or_else(|| {
        polyglot_sql::Error::Internal(format!("dialect {writer} is not registered"))
    })?;
    transform_all(e, &|n| match n {
        Expression::Function(f) if f.name.starts_with(VERBATIM) => {
            let sql = verbatim_text(&f, &d).unwrap_or_else(|| Ok(String::new()))?;
            Ok(Expression::Raw(Raw { sql }))
        }
        other => Ok(other),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::transforms::test_util::tr;
    use crate::engine::Engine::*;
    use crate::TranslateOptions;

    #[test]
    fn tsql_parts() {
        assert_eq!(tsql_part("w"), Some("weekday"));
        assert_eq!(tsql_part("y"), Some("dayofyear"));
        assert_eq!(tsql_part("n"), Some("minute"));
        assert_eq!(tsql_part("m"), Some("month"));
        assert_eq!(tsql_part("nope"), None);
    }

    #[test]
    fn date_calls_are_protected_only_as_calls() {
        let ctx = crate::ast::transforms::test_util::ctx(DuckDb);
        assert_eq!(
            protect_date_calls("SELECT DATEPART(w, d), dateadd (dy, 1, d), 'DATEPART(' FROM t", &ctx)
                .as_deref(),
            Some("SELECT ohdsi_written_DATEPART(w, d), ohdsi_written_dateadd (dy, 1, d), 'DATEPART(' FROM t")
        );
        assert_eq!(
            protect_date_calls("SELECT datepart, x.DATEADD(a) FROM t", &ctx),
            None
        );
        assert_eq!(protect_date_calls("SELECT a FROM t", &ctx), None);
        assert_eq!(
            restore_date_calls("IF ohdsi_written_DATEPART(w, d) = 1".to_string()),
            "IF DATEPART(w, d) = 1"
        );
    }

    #[test]
    fn tsql_family_keeps_every_date_call_as_written() {
        for t in [SqlServer, Pdw, Synapse] {
            for sql in [
                "SELECT DATEPART(w, d) FROM t",
                "SELECT DATEADD(dy, 1, d) FROM t",
                "SELECT DATEDIFF(yy, a, b) FROM t",
                "SELECT CONVERT(VARCHAR(10), d, 120) FROM t",
            ] {
                assert_eq!(tr(sql, t), sql, "{t:?}");
            }
        }
    }

    #[test]
    fn arguments_are_still_translated() {
        assert_eq!(
            tr("SELECT DATEPART(hour, ISNULL(d, e)) FROM #t", PostgreSql),
            "SELECT DATEPART(hour, COALESCE(d, e)) FROM t"
        );
        assert_eq!(
            tr("SELECT DATEDIFF(week, a, ISNULL(b, c)) FROM #t", Oracle),
            "SELECT DATEDIFF(week, a, NVL(b, c)) FROM abcdefght"
        );
    }

    #[test]
    fn ambiguous_abbreviations_are_rejected_on_redshift_and_snowflake() {
        let opts = TranslateOptions {
            temp_emulation_schema: None,
            session_id: Some("abcdefgh".into()),
            ..Default::default()
        };
        for (t, sql) in [
            (Redshift, "SELECT DATEADD(y, 1, d) FROM t"),
            (Redshift, "SELECT DATEPART(w, d) FROM t"),
            (Redshift, "SELECT DATEPART(dw, d) FROM t"),
            (Snowflake, "SELECT DATEPART(m, d) FROM t"),
            (Snowflake, "SELECT DATEDIFF_BIG(m, a, b) FROM t"),
            (Snowflake, "SELECT DATEDIFF(w, a, b) FROM t"),
            (Snowflake, "SELECT DATEPART(weekday, d) FROM t"),
        ] {
            let err = crate::translate(sql, t, &opts).unwrap_err().to_string();
            assert!(
                err.contains("date part") || err.contains("weekday"),
                "{err}"
            );
        }
    }

    #[test]
    fn snowflake_spells_out_sqlrenders_abbreviations() {
        assert_eq!(
            tr(
                "SELECT DATEADD(M, 1, DATEADD(ss, 2, d)), DATEDIFF(mcs, a, b), DATEADD(mm, 1, d) FROM t",
                Snowflake
            ),
            "SELECT DATEADD(month, 1, DATEADD(second, 2, d)), DATEDIFF(microsecond, a, b), \
             DATEADD(mm, 1, d) FROM t"
        );
    }

    #[test]
    fn datepart_in_an_if_condition_is_restored() {
        assert_eq!(
            tr("IF DATEPART(w, @d) = 1 SELECT 1", SqlServer),
            "IF DATEPART(w, @d) = 1 SELECT 1"
        );
    }
}
