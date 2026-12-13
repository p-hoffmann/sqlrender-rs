//! HANA SQL evaluated on PostgreSQL and DuckDB after translation by polyglot's HANA dialect.
//! Each statement returns one value; the expected value is the result HANA documents.

/// `(HANA statement, expected value)`. Dates and integral numbers in normalised form
/// (see `exec::normalise_cell`).
pub const FUNCTIONS: &[(&str, &str)] = &[
    (
        "SELECT ADD_DAYS(TO_DATE('2020-02-28'), 2) FROM DUMMY",
        "2020-03-01",
    ),
    (
        "SELECT ADD_DAYS(TO_DATE('2020-03-01'), -1) FROM DUMMY",
        "2020-02-29",
    ),
    // ADD_MONTHS and ADD_YEARS return the last day of a shorter target month.
    (
        "SELECT ADD_MONTHS(TO_DATE('2020-01-31'), 1) FROM DUMMY",
        "2020-02-29",
    ),
    (
        "SELECT ADD_MONTHS(TO_DATE('2009-12-05'), 1) FROM DUMMY",
        "2010-01-05",
    ),
    (
        "SELECT ADD_YEARS(TO_DATE('2020-02-29'), 1) FROM DUMMY",
        "2021-02-28",
    ),
    (
        "SELECT ADD_SECONDS(TO_TIMESTAMP('2012-01-01 23:30:45'), 60 * 30) FROM DUMMY",
        "2012-01-02 00:00:45",
    ),
    ("SELECT IFNULL(NULL, 'b') FROM DUMMY", "b"),
    ("SELECT IFNULL('a', 'b') FROM DUMMY", "a"),
    ("SELECT TO_DATE('2020-01-15') FROM DUMMY", "2020-01-15"),
    (
        "SELECT TO_TIMESTAMP('2020-01-15 10:20:30') FROM DUMMY",
        "2020-01-15 10:20:30",
    ),
    (
        "SELECT TO_DATE('15.01.2020', 'DD.MM.YYYY') FROM DUMMY",
        "2020-01-15",
    ),
    (
        "SELECT TO_VARCHAR(TO_DATE('2020-01-15'), 'DD/MM/YYYY') FROM DUMMY",
        "15/01/2020",
    ),
    // TO_VARCHAR of a DATE is its 'YYYY-MM-DD' form.
    (
        "SELECT TO_VARCHAR(TO_DATE('2020-01-15')) FROM DUMMY",
        "2020-01-15",
    ),
    ("SELECT TO_NVARCHAR(42) FROM DUMMY", "42"),
    ("SELECT TO_NCLOB('abc') FROM DUMMY", "abc"),
    ("SELECT TO_INTEGER('42') FROM DUMMY", "42"),
    // A conversion to an integer type truncates the fractional part.
    ("SELECT TO_INTEGER(42.9) FROM DUMMY", "42"),
    ("SELECT TO_INTEGER(-42.9) FROM DUMMY", "-42"),
    ("SELECT TO_INTEGER('0.99999999999') FROM DUMMY", "0"),
    (
        "SELECT TO_BIGINT('9007199254740993') FROM DUMMY",
        "9007199254740993",
    ),
    ("SELECT TO_DOUBLE('2.5') FROM DUMMY", "2.5"),
    ("SELECT TO_DECIMAL(2.5) FROM DUMMY", "2.5"),
    ("SELECT CAST('abc' AS NVARCHAR) FROM DUMMY", "abc"),
    (
        "SELECT CAST('2020-01-15 10:20:30' AS SECONDDATE) FROM DUMMY",
        "2020-01-15 10:20:30",
    ),
    ("SELECT YEAR(TO_DATE('2020-01-15')) FROM DUMMY", "2020"),
    ("SELECT MONTH(TO_DATE('2020-01-15')) FROM DUMMY", "1"),
    ("SELECT DAYOFMONTH(TO_DATE('2020-01-15')) FROM DUMMY", "15"),
    ("SELECT UPPER('abc') FROM DUMMY", "ABC"),
    ("SELECT LOWER('ABC') FROM DUMMY", "abc"),
    ("SELECT LENGTH('abcd') FROM DUMMY", "4"),
    ("SELECT LEFT('abcdef', 2) FROM DUMMY", "ab"),
    ("SELECT ABS(-3) FROM DUMMY", "3"),
    ("SELECT FLOOR(2.7) FROM DUMMY", "2"),
    ("SELECT CEIL(2.1) FROM DUMMY", "3"),
    ("SELECT ROUND(2.5) FROM DUMMY", "3"),
    ("SELECT ROUND(2.345, 2) FROM DUMMY", "2.35"),
    // A start position of 0 is treated as 1.
    (
        "SELECT SUBSTR(s, 0, 3) FROM (SELECT 'abcdef' AS s FROM DUMMY) AS t",
        "abc",
    ),
    (
        "SELECT SUBSTR(s, 2, 3) FROM (SELECT 'abcdef' AS s FROM DUMMY) AS t",
        "bcd",
    ),
    (
        "SELECT STRING_AGG(s, ',' ORDER BY s) FROM \
         (SELECT 'b' AS s FROM DUMMY UNION ALL SELECT 'a' AS s FROM DUMMY) AS t",
        "a,b",
    ),
    (
        "SELECT CASE WHEN CURRENT_DATE > TO_DATE('2020-01-01') THEN 1 ELSE 0 END FROM DUMMY",
        "1",
    ),
    (
        "SELECT CASE WHEN CURRENT_UTCTIMESTAMP > TO_TIMESTAMP('2020-01-01 00:00:00') \
         THEN 1 ELSE 0 END FROM DUMMY",
        "1",
    ),
    (
        "SELECT TOP 1 s FROM (SELECT 'b' AS s FROM DUMMY UNION ALL SELECT 'a' AS s FROM DUMMY) \
         AS t ORDER BY s",
        "a",
    ),
];

/// Date differences, with values that tell boundary counting from completed units apart.
pub const DATE_DIFFERENCES: &[(&str, &str)] = &[
    // DAYS_BETWEEN(a, b) is b - a.
    (
        "SELECT DAYS_BETWEEN(TO_DATE('2009-12-05'), TO_DATE('2010-01-05')) FROM DUMMY",
        "31",
    ),
    (
        "SELECT DAYS_BETWEEN(TO_DATE('2020-02-01'), TO_DATE('2020-01-31')) FROM DUMMY",
        "-1",
    ),
    (
        "SELECT SECONDS_BETWEEN(TO_TIMESTAMP('2009-12-05 00:00:00'), \
         TO_TIMESTAMP('2010-01-05 00:00:00')) FROM DUMMY",
        "2678400",
    ),
    (
        "SELECT SECONDS_BETWEEN(TO_TIMESTAMP('2020-01-01 23:59:59'), \
         TO_TIMESTAMP('2020-01-02 00:00:01')) FROM DUMMY",
        "2",
    ),
    // MONTHS_BETWEEN and YEARS_BETWEEN count completed months and years.
    (
        "SELECT MONTHS_BETWEEN(TO_DATE('2020-01-31'), TO_DATE('2020-02-01')) FROM DUMMY",
        "0",
    ),
    (
        "SELECT MONTHS_BETWEEN(TO_DATE('2020-01-15'), TO_DATE('2020-02-14')) FROM DUMMY",
        "0",
    ),
    (
        "SELECT MONTHS_BETWEEN(TO_DATE('2020-01-15'), TO_DATE('2020-03-15')) FROM DUMMY",
        "2",
    ),
    (
        "SELECT MONTHS_BETWEEN(TO_DATE('2020-03-15'), TO_DATE('2020-01-15')) FROM DUMMY",
        "-2",
    ),
    // A month is complete once the start's day of month is reached, so a month-end start
    // does not complete a month at the end of a shorter month (to be checked on HANA, Task 6).
    (
        "SELECT MONTHS_BETWEEN(TO_DATE('2020-01-31'), TO_DATE('2020-02-29')) FROM DUMMY",
        "0",
    ),
    (
        "SELECT MONTHS_BETWEEN(TO_DATE('2020-03-31'), TO_DATE('2020-02-29')) FROM DUMMY",
        "-1",
    ),
    (
        "SELECT YEARS_BETWEEN(TO_DATE('2020-02-29'), TO_DATE('2021-02-28')) FROM DUMMY",
        "0",
    ),
    (
        "SELECT YEARS_BETWEEN(TO_DATE('2019-12-31'), TO_DATE('2020-01-01')) FROM DUMMY",
        "0",
    ),
    (
        "SELECT YEARS_BETWEEN(TO_DATE('2019-06-02'), TO_DATE('2021-06-01')) FROM DUMMY",
        "1",
    ),
    (
        "SELECT YEARS_BETWEEN(TO_DATE('2019-06-01'), TO_DATE('2021-06-01')) FROM DUMMY",
        "2",
    ),
];

/// Values whose rendering shows the result type: compared as the database returns them,
/// without dropping a `00:00:00` time.
pub const DATE_TYPED: &[(&str, &str)] = &[
    (
        "SELECT ADD_DAYS(TO_DATE('2020-01-01'), 1) FROM DUMMY",
        "2020-01-02",
    ),
    (
        "SELECT ADD_MONTHS(TO_DATE('2020-01-31'), 1) FROM DUMMY",
        "2020-02-29",
    ),
    (
        "SELECT ADD_YEARS(DATE '2020-02-29', 1) FROM DUMMY",
        "2021-02-28",
    ),
    (
        "SELECT TO_VARCHAR(ADD_DAYS(TO_DATE('2020-01-01'), 1)) FROM DUMMY",
        "2020-01-02",
    ),
    (
        "SELECT TO_VARCHAR(TO_DATE('2020-01-15')) FROM DUMMY",
        "2020-01-15",
    ),
    (
        "SELECT ADD_SECONDS(TO_DATE('2020-01-01'), 1) FROM DUMMY",
        "2020-01-01 00:00:01",
    ),
];

/// `sql` translated from HANA to a polyglot target dialect.
pub fn hana_to(sql: &str, target: &str) -> String {
    let statements = polyglot_sql::transpile_by_name(sql, "hana", target)
        .unwrap_or_else(|e| panic!("{sql} -> {target}: {e}"));
    assert_eq!(statements.len(), 1, "{sql}");
    statements.into_iter().next().unwrap()
}
