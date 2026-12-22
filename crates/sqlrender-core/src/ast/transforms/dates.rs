//! T-SQL date functions (source side), spelled as SqlRender spells them.
//!
//! | T-SQL | DuckDB | PostgreSQL |
//! |---|---|---|
//! | `DATEADD(day, n, d)` | `(d + TO_DAYS(CAST(n AS INTEGER)))` | `(d + n*INTERVAL'1 day')` |
//! | `DATEDIFF(day, s, e)` | `(CAST(e AS DATE) - CAST(s AS DATE))` | same |
//! | `DATEDIFF(year, s, e)` | `(EXTRACT(YEAR FROM CAST(e AS DATE)) - …)` | same |
//! | `DATEDIFF(month, s, e)` | `(EXTRACT(YEAR FROM age(…))*12 + EXTRACT(MONTH FROM age(…)))` | same |
//! | `DATEDIFF(hour, s, e)` | `DATE_DIFF('hour', CAST(s AS TIMESTAMP), CAST(e AS TIMESTAMP))` | `(EXTRACT(EPOCH FROM (e - s)) / 3600)` |
//! | `CONVERT(VARCHAR, d, 112)` | `STRFTIME(d, '%Y%m%d')` | `TO_CHAR(d, 'YYYYMMDD')` |
//! | `CONVERT(DATE, x)` | `CAST(x AS DATE)` | `TO_DATE(x, 'yyyymmdd')` |
//! | `YEAR(d)` / `MONTH(d)` / `DAY(d)` | `YEAR(CAST(d AS DATE))` / … | `EXTRACT(YEAR FROM d)` / … |
//!
//! DuckDB cannot cast a `'YYYYMMDD'` string to a date, so there a cast to `DATE` of an
//! 8-digit string literal or of a string concatenation (`+` tagged by `concat::mark`, `CONCAT`) — including the casts
//! the rules above create — reads it with `strptime(…, '%Y%m%d')` first.
//!
//! Known limitation: the `DATEDIFF(month, …)` rule intentionally matches SqlRender's output, not SQL
//! Server's semantics. SQL Server counts month boundaries crossed (2012-01-31 to 2012-02-01 is 1);
//! `age()` counts full elapsed months (the same dates give 0). `DATEDIFF(year, …)` does use boundary
//! counting, so the two units are not consistent with each other. See
//! `fixtures/exec/datediff_month_boundary.sql` (an ignored exec test that keeps the gap visible).
//!
//! Date parts outside the table (e.g. `week`) and `CONVERT` styles other than 112 never get
//! here unless `date_guard` lets them through: it keeps every date call a target has no pinned
//! translation for as written.
//!
//! Redshift has `DATEADD`, `DATEDIFF` and `DATEPART` of its own; SqlRender only spells out
//! T-SQL's date part abbreviations (`dd` → `day`, `m`/`mm` → `month`, `yy`/`yyyy` → `year`,
//! `q`/`qq` → `quarter`, `wk`/`ww` → `week`, `hh` → `hour`, `mi`/`n` → `minute`, `ss` →
//! `second`, `mcs` → `microsecond`; Redshift reads `m` as minutes) and casts `DATEADD`'s count
//! to `int`: `DATEADD(day,CAST(n as int),d)`, `DATEDIFF(day,s,e)`, `DATEPART(day,d)`.
//! `DATEDIFF_BIG`, which Redshift lacks, is `DATEDIFF`. `CONVERT(DATE, x)` is `CAST(x AS DATE)`;
//! `CONVERT(VARCHAR, d, 112)` and `YEAR(d)` / `MONTH(d)` / `DAY(d)` are as on PostgreSQL.

use super::build::{
    add, call_args, cast, date_part_word, div, extract, integer, mul, number, paren, string,
    string_value, sub, target_func, timestamp,
};
use super::redshift::{cast_as, verbatim};
use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use polyglot_sql::expressions::{DataType, DateTimeField, Interval, Literal, UnaryFunc, Var};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::Expression;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Second,
    Minute,
    Hour,
    Day,
    Month,
    Year,
}

impl Part {
    /// T-SQL's names and abbreviations for the date parts SqlRender translates.
    fn parse(e: &Expression) -> Option<Part> {
        Some(match date_part_word(e)?.as_str() {
            "second" | "ss" | "s" => Part::Second,
            "minute" | "mi" | "n" => Part::Minute,
            "hour" | "hh" => Part::Hour,
            "day" | "dd" | "d" => Part::Day,
            "month" | "mm" | "m" => Part::Month,
            "year" | "yyyy" | "yy" => Part::Year,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Part::Second => "second",
            Part::Minute => "minute",
            Part::Hour => "hour",
            Part::Day => "day",
            Part::Month => "month",
            Part::Year => "year",
        }
    }
}

pub(crate) fn rewrite(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let t = Target(ctx.target);
    transform_all(e, &|n| {
        let out = if let Some(args) = call_args(&n, "DATEADD", 3) {
            t.date_add(args)
        } else if let Some(args) = call_args(&n, "DATEDIFF", 3) {
            t.date_diff(args)
        } else if let Some(args) = call_args(&n, "DATEDIFF_BIG", 3).filter(|_| t.redshift()) {
            t.date_diff(args)
        } else if let Some(args) =
            call_args(&n, "DATEPART", 2).or_else(|| call_args(&n, "DATE_PART", 2))
        {
            t.date_part_call(args)
        } else if let Some(args) = call_args(&n, "CONVERT", 3) {
            t.convert_style(args)
        } else if let Some(args) = call_args(&n, "CONVERT", 2) {
            t.convert_date(args)
        } else {
            None
        };
        Ok(match (out, n) {
            (Some(out), _) => out,
            (None, Expression::Year(u)) => t.date_part(DateTimeField::Year, *u, Expression::Year),
            (None, Expression::Month(u)) => {
                t.date_part(DateTimeField::Month, *u, Expression::Month)
            }
            (None, Expression::Day(u)) => t.date_part(DateTimeField::Day, *u, Expression::Day),
            (None, Expression::Cast(c)) if t.duck() && c.to == DataType::Date => {
                t.duck_date(c.this.clone()).unwrap_or(Expression::Cast(c))
            }
            (None, n) => n,
        })
    })
}

#[derive(Clone, Copy)]
struct Target(TargetDialect);

impl Target {
    fn duck(self) -> bool {
        matches!(self.0, TargetDialect::DuckDb | TargetDialect::TrexDb)
    }

    fn redshift(self) -> bool {
        self.0 == TargetDialect::Redshift
    }

    fn call(self, name: &str, args: Vec<Expression>) -> Expression {
        target_func(self.0, name, args)
    }

    /// Redshift: a date part argument with T-SQL's abbreviation spelled out (see the module
    /// docs); `lower`: a word written otherwise in lower case.
    fn redshift_part(self, e: &Expression, lower: bool) -> Expression {
        let word = date_part_word(e);
        let full = match word.as_deref() {
            Some("dd") => Some("day"),
            Some("m" | "mm") => Some("month"),
            Some("yyyy" | "yy") => Some("year"),
            Some("qq" | "q") => Some("quarter"),
            Some("wk" | "ww") => Some("week"),
            Some("hh") => Some("hour"),
            Some("mi" | "n") => Some("minute"),
            Some("ss") => Some("second"),
            Some("mcs") => Some("microsecond"),
            _ => None,
        };
        let var = |w: &str| {
            Expression::Var(Box::new(Var {
                this: w.to_string(),
            }))
        };
        match (full, word) {
            (Some(full), _) => var(full),
            (None, Some(w)) if lower => var(&w),
            _ => e.clone(),
        }
    }

    /// `YEAR(d)` and friends: `EXTRACT` on PostgreSQL (which has no `YEAR`), the same call
    /// on a `DATE` cast on DuckDB.
    fn date_part(
        self,
        field: DateTimeField,
        mut u: UnaryFunc,
        node: fn(Box<UnaryFunc>) -> Expression,
    ) -> Expression {
        if self.duck() {
            u.this = self.date_cast(u.this);
            node(Box::new(u))
        } else {
            extract(field, u.this)
        }
    }

    /// `DATEPART(year|month|day, d)` (polyglot's parser spells it `DATE_PART`): on DuckDB the same `YEAR(CAST(d AS DATE))` as `YEAR(d)`.
    /// Other targets and parts are left to polyglot.
    fn date_part_call(self, args: &[Expression]) -> Option<Expression> {
        if self.redshift() {
            let part = self.redshift_part(&args[0], true);
            return Some(verbatim("DATEPART", vec![part, args[1].clone()]));
        }
        if !self.duck() {
            return None;
        }
        let d = self.date_cast(args[1].clone());
        let u = |d| Box::new(UnaryFunc::new(d));
        match Part::parse(&args[0])? {
            Part::Year => Some(Expression::Year(u(d))),
            Part::Month => Some(Expression::Month(u(d))),
            Part::Day => Some(Expression::Day(u(d))),
            _ => None,
        }
    }

    /// `DATEADD(part, n, d)`.
    fn date_add(self, args: &[Expression]) -> Option<Expression> {
        if self.redshift() {
            let part = self.redshift_part(&args[0], false);
            let n = cast_as(args[1].clone(), "int");
            return Some(verbatim("DATEADD", vec![part, n, args[2].clone()]));
        }
        let part = Part::parse(&args[0])?;
        let (n, d) = (args[1].clone(), args[2].clone());
        let delta = if self.duck() {
            let to = match part {
                Part::Second => "TO_SECONDS",
                Part::Minute => "TO_MINUTES",
                Part::Hour => "TO_HOURS",
                Part::Day => "TO_DAYS",
                Part::Month => "TO_MONTHS",
                Part::Year => "TO_YEARS",
            };
            self.call(to, vec![cast(n, integer())])
        } else {
            let one = Expression::Interval(Box::new(Interval {
                this: Some(string(&format!("1 {}", part.name()))),
                unit: None,
            }));
            mul(n, one)
        };
        Some(paren(add(d, delta)))
    }

    /// `DATEDIFF(part, start, end)`.
    fn date_diff(self, args: &[Expression]) -> Option<Expression> {
        if self.redshift() {
            let part = self.redshift_part(&args[0], false);
            return Some(verbatim(
                "DATEDIFF",
                vec![part, args[1].clone(), args[2].clone()],
            ));
        }
        let part = Part::parse(&args[0])?;
        let (start, end) = (args[1].clone(), args[2].clone());
        let as_date = |e: Expression| self.date_cast(e);
        Some(match part {
            Part::Day => paren(sub(as_date(end), as_date(start))),
            Part::Year => paren(sub(
                extract(DateTimeField::Year, as_date(end)),
                extract(DateTimeField::Year, as_date(start)),
            )),
            Part::Month => {
                let age = || self.call("age", vec![as_date(end.clone()), as_date(start.clone())]);
                paren(add(
                    mul(extract(DateTimeField::Year, age()), number(12)),
                    extract(DateTimeField::Month, age()),
                ))
            }
            Part::Hour | Part::Minute | Part::Second if self.duck() => self.call(
                "DATE_DIFF",
                vec![
                    string(part.name()),
                    cast(start, timestamp()),
                    cast(end, timestamp()),
                ],
            ),
            Part::Hour | Part::Minute | Part::Second => {
                let seconds = extract(DateTimeField::Epoch, paren(sub(end, start)));
                match part {
                    Part::Hour => paren(div(seconds, number(3600))),
                    Part::Minute => paren(div(seconds, number(60))),
                    _ => seconds,
                }
            }
        })
    }

    /// `CONVERT(VARCHAR, d, 112)`: a date as `YYYYMMDD` text.
    fn convert_style(self, args: &[Expression]) -> Option<Expression> {
        let is_varchar = match &args[0] {
            Expression::DataType(DataType::VarChar { .. }) => true,
            Expression::DataType(DataType::Custom { name }) => name.eq_ignore_ascii_case("VARCHAR"),
            _ => false,
        };
        let style_112 = matches!(&args[2], Expression::Literal(l) if matches!(l.as_ref(), Literal::Number(n) if n == "112"));
        if !(is_varchar && style_112) {
            return None;
        }
        let d = args[1].clone();
        Some(if self.duck() {
            self.call("STRFTIME", vec![d, string("%Y%m%d")])
        } else {
            self.call("TO_CHAR", vec![d, string("YYYYMMDD")])
        })
    }

    /// `CONVERT(DATE, x)`.
    fn convert_date(self, args: &[Expression]) -> Option<Expression> {
        if !matches!(&args[0], Expression::DataType(DataType::Date)) {
            return None;
        }
        let x = args[1].clone();
        Some(if self.duck() {
            self.date_cast(x)
        } else if self.redshift() {
            cast_as(x, "DATE")
        } else {
            self.call("TO_DATE", vec![x, string("yyyymmdd")])
        })
    }

    /// `CAST(e AS DATE)`, through `strptime` on DuckDB where needed.
    fn date_cast(self, e: Expression) -> Expression {
        if self.duck() {
            if let Some(c) = self.duck_date(e.clone()) {
                return c;
            }
        }
        cast(e, DataType::Date)
    }

    /// `CAST(strptime(e, '%Y%m%d') AS DATE)` if `e` is `YYYYMMDD` text DuckDB cannot cast.
    fn duck_date(self, e: Expression) -> Option<Expression> {
        let yyyymmdd =
            string_value(&e).is_some_and(|s| s.len() == 8 && s.bytes().all(|b| b.is_ascii_digit()));
        let concatenation = super::concat::is_concatenation(&e)
            || matches!(&e, Expression::Function(f) if f.name.eq_ignore_ascii_case("CONCAT"));
        (yyyymmdd || concatenation).then(|| {
            cast(
                self.call("strptime", vec![e, string("%Y%m%d")]),
                DataType::Date,
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::{duck, pg};

    #[test]
    fn dateadd_duckdb() {
        assert_eq!(
            duck("DATEADD(day, 1, a)"),
            "(a + TO_DAYS(CAST(1 AS INTEGER)))"
        );
        assert_eq!(
            duck("DATEADD(mm,2,date)"),
            "(date + TO_MONTHS(CAST(2 AS INTEGER)))"
        );
        assert_eq!(
            duck("DATEADD(yy,2,date)"),
            "(date + TO_YEARS(CAST(2 AS INTEGER)))"
        );
        assert_eq!(
            duck("DATEADD(DAY, -2.0, date)"),
            "(date + TO_DAYS(CAST(-2.0 AS INTEGER)))"
        );
        assert_eq!(
            duck("DATEADD(second, s, t)"),
            "(t + TO_SECONDS(CAST(s AS INTEGER)))"
        );
    }

    #[test]
    fn dateadd_postgresql() {
        assert_eq!(pg("DATEADD(mm,1,date)"), "(date + 1 * INTERVAL '1 month')");
        assert_eq!(pg("DATEADD(dd,a+1,d)"), "(d + (a + 1) * INTERVAL '1 day')");
    }

    #[test]
    fn datediff_day() {
        assert_eq!(
            duck("DATEDIFF(day, d, e)"),
            "(CAST(e AS DATE) - CAST(d AS DATE))"
        );
        assert_eq!(
            pg("DATEDIFF(dd, d, e)"),
            "(CAST(e AS DATE) - CAST(d AS DATE))"
        );
    }

    #[test]
    fn datediff_year_and_month() {
        assert_eq!(
            duck("DATEDIFF(YEAR, d1, d2)"),
            "(EXTRACT(YEAR FROM CAST(d2 AS DATE)) - EXTRACT(YEAR FROM CAST(d1 AS DATE)))"
        );
        assert_eq!(
            pg("DATEDIFF(month, s, e)"),
            "(EXTRACT(YEAR FROM age(CAST(e AS DATE), CAST(s AS DATE))) * 12 \
             + EXTRACT(MONTH FROM age(CAST(e AS DATE), CAST(s AS DATE))))"
        );
    }

    #[test]
    fn datediff_time_parts() {
        assert_eq!(
            duck("DATEDIFF(hour, s, e)"),
            "DATE_DIFF('hour', CAST(s AS TIMESTAMP), CAST(e AS TIMESTAMP))"
        );
        assert_eq!(
            pg("DATEDIFF(hour, s, e)"),
            "(EXTRACT(EPOCH FROM (e - s)) / 3600)"
        );
        assert_eq!(
            pg("DATEDIFF(minute, s, e)"),
            "(EXTRACT(EPOCH FROM (e - s)) / 60)"
        );
        assert_eq!(pg("DATEDIFF(second, s, e)"), "EXTRACT(EPOCH FROM (e - s))");
    }

    #[test]
    fn yyyymmdd_literal_in_date_context_duckdb() {
        assert_eq!(
            duck("CAST('20000101' AS DATE)"),
            "CAST(strptime('20000101', '%Y%m%d') AS DATE)"
        );
        assert_eq!(
            duck("CONVERT(DATE, '20000101')"),
            "CAST(strptime('20000101', '%Y%m%d') AS DATE)"
        );
        assert_eq!(
            duck("CAST(CONCAT('2000', '0101') AS DATE)"),
            "CAST(strptime(CONCAT('2000', '0101'), '%Y%m%d') AS DATE)"
        );
        assert_eq!(
            duck("CAST('2000' + b AS DATE)"),
            "CAST(strptime('2000' || b, '%Y%m%d') AS DATE)"
        );
        assert_eq!(
            duck("SELECT DATEDIFF(DAY, '20000131', '20000101')"),
            "SELECT (CAST(strptime('20000101', '%Y%m%d') AS DATE) \
             - CAST(strptime('20000131', '%Y%m%d') AS DATE))"
        );
        // Columns and ISO dates cast directly.
        assert_eq!(duck("CAST(a AS DATE)"), "CAST(a AS DATE)");
        assert_eq!(
            duck("CAST('2000-01-01' AS DATE)"),
            "CAST('2000-01-01' AS DATE)"
        );
        // PostgreSQL casts 'YYYYMMDD' natively.
        assert_eq!(pg("CAST('20000101' AS DATE)"), "CAST('20000101' AS DATE)");
    }

    #[test]
    fn convert_varchar_112() {
        assert_eq!(
            duck("SELECT CONVERT(VARCHAR,start_date,112) FROM t"),
            "SELECT STRFTIME(start_date, '%Y%m%d') FROM t"
        );
        assert_eq!(
            pg("SELECT CONVERT(VARCHAR,start_date,112) FROM t"),
            "SELECT TO_CHAR(start_date, 'YYYYMMDD') FROM t"
        );
    }

    #[test]
    fn convert_date_postgresql() {
        assert_eq!(pg("CONVERT(DATE, a)"), "TO_DATE(a, 'yyyymmdd')");
    }

    #[test]
    fn datepart_duckdb() {
        assert_eq!(
            duck("SELECT DATEPART(YEAR, d), DATEPART(month, d), DATEPART(DAY, d) FROM t"),
            "SELECT YEAR(CAST(d AS DATE)), MONTH(CAST(d AS DATE)), DAY(CAST(d AS DATE)) FROM t"
        );
    }

    #[test]
    fn year_month_day() {
        assert_eq!(
            pg("SELECT YEAR(d), MONTH(d), DAY(d) FROM t"),
            "SELECT EXTRACT(YEAR FROM d), EXTRACT(MONTH FROM d), EXTRACT(DAY FROM d) FROM t"
        );
        assert_eq!(
            duck("SELECT YEAR(d), MONTH(d), DAY(d) FROM t"),
            "SELECT YEAR(CAST(d AS DATE)), MONTH(CAST(d AS DATE)), DAY(CAST(d AS DATE)) FROM t"
        );
        assert_eq!(
            duck("SELECT YEAR('20200131')"),
            "SELECT YEAR(CAST(strptime('20200131', '%Y%m%d') AS DATE))"
        );
    }
}

/// `CONVERT(VARCHAR, d, <style>)` on every target, pinned. 112 is SqlRender's own style (its
/// rules, per target); 101 is a date-only style polyglot formats (see `date_guard`); 120 and
/// 23 depend on the value's type in SQL Server and stay as written, as every style does on
/// sql server, pdw, synapse and sqlite extended. `tests/date_coverage.rs` checks every style.
#[cfg(test)]
mod convert_styles {
    use crate::ast::transforms::test_util::tr;
    use crate::dialect::TargetDialect;
    use crate::engine::Engine::*;

    fn check(target: TargetDialect, want: [&str; 4]) {
        for (style, want) in ["112", "101", "120", "23"].into_iter().zip(want) {
            let sql = format!("SELECT CONVERT(VARCHAR, d, {style})");
            assert_eq!(tr(&sql, target), want, "{target:?} {sql}");
        }
    }

    #[test]
    fn duckdb_family() {
        for t in [DuckDb, TrexDb] {
            check(
                t,
                [
                    "SELECT STRFTIME(d, '%Y%m%d')",
                    "SELECT CAST(STRFTIME(d, '%m/%d/%Y') AS VARCHAR(30))",
                    "SELECT CONVERT(VARCHAR, d, 120)",
                    "SELECT CONVERT(VARCHAR, d, 23)",
                ],
            );
        }
    }

    #[test]
    fn postgresql_and_redshift() {
        for t in [PostgreSql, Redshift] {
            check(
                t,
                [
                    "SELECT TO_CHAR(d, 'YYYYMMDD')",
                    "SELECT CAST(TO_CHAR(d, 'MM/DD/YYYY') AS VARCHAR(30))",
                    "SELECT CONVERT(VARCHAR, d, 120)",
                    "SELECT CONVERT(VARCHAR, d, 23)",
                ],
            );
        }
    }

    #[test]
    fn snowflake() {
        check(
            Snowflake,
            [
                "SELECT TO_CHAR(d, 'YYYYMMDD')",
                "SELECT CAST(TO_CHAR(d, 'mm/DD/yyyy') AS VARCHAR(30))",
                "SELECT CONVERT(VARCHAR, d, 120)",
                "SELECT CONVERT(VARCHAR, d, 23)",
            ],
        );
    }

    #[test]
    fn oracle() {
        check(
            Oracle,
            [
                "SELECT TO_CHAR(d, 'YYYYMMDD') FROM DUAL",
                "SELECT CAST(TO_CHAR(d, 'MM/DD/YYYY') AS VARCHAR2(30)) FROM DUAL",
                "SELECT CONVERT(VARCHAR, d, 120) FROM DUAL",
                "SELECT CONVERT(VARCHAR, d, 23) FROM DUAL",
            ],
        );
    }

    #[test]
    fn sqlite() {
        // 112: SqlRender's rule, without `'unixepoch'` (see the sqlite module docs). Other
        // styles have no SqlRender rule and stay as written, so they fail when run instead of
        // reading seconds as Julian days.
        check(
            Sqlite,
            [
                "SELECT CAST(STRFTIME('%Y%m%d', d) AS REAL)",
                "SELECT CONVERT(VARCHAR, d, 101)",
                "SELECT CONVERT(VARCHAR, d, 120)",
                "SELECT CONVERT(VARCHAR, d, 23)",
            ],
        );
    }

    #[test]
    fn kept_as_written() {
        for t in [SqlServer, Pdw, Synapse, SqliteExtended] {
            check(
                t,
                [
                    "SELECT CONVERT(VARCHAR, d, 112)",
                    "SELECT CONVERT(VARCHAR, d, 101)",
                    "SELECT CONVERT(VARCHAR, d, 120)",
                    "SELECT CONVERT(VARCHAR, d, 23)",
                ],
            );
        }
    }
}
