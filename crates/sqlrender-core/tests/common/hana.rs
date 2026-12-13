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

/// `'ABC' LIKE_REGEXPR 'a.c'` with and without `FLAG 'i'`.
pub const REGEX_FLAG_I: &[(&str, &str)] = &[
    (
        "SELECT CASE WHEN 'ABC' LIKE_REGEXPR 'a.c' FLAG 'i' THEN 1 ELSE 0 END FROM DUMMY",
        "1",
    ),
    (
        "SELECT CASE WHEN 'ABC' LIKE_REGEXPR 'a.c' THEN 1 ELSE 0 END FROM DUMMY",
        "0",
    ),
];

/// One step of a script run on PostgreSQL and DuckDB: a HANA statement, translated, or setup
/// SQL both targets run as written.
pub enum Step {
    Hana(&'static str),
    Native(&'static str),
}

/// Scripts whose last step is a HANA query with one value, and that value. Each script runs on
/// a new connection.
pub const PREDICATES: &[(&[Step], &str)] = &[
    // LIKE_REGEXPR matches anywhere in the value's string form.
    (
        &[Step::Hana(
            "SELECT CASE WHEN 'xxABCxx' LIKE_REGEXPR 'B' THEN 1 ELSE 0 END FROM DUMMY",
        )],
        "1",
    ),
    (
        &[Step::Hana(
            "SELECT CASE WHEN 12345 LIKE_REGEXPR '23' FLAG 'i' THEN 1 ELSE 0 END FROM DUMMY",
        )],
        "1",
    ),
    (
        &[Step::Hana(
            "SELECT CASE WHEN 'abc' NOT LIKE_REGEXPR '^b' THEN 1 ELSE 0 END FROM DUMMY",
        )],
        "1",
    ),
    (
        &[Step::Hana(
            "SELECT CASE WHEN 'it''s colour' LIKE_REGEXPR 'it''s colou?r' FLAG 'i' THEN 1 ELSE 0 END \
             FROM DUMMY",
        )],
        "1",
    ),
    (
        &[Step::Hana(
            "SELECT CASE WHEN 'abc' LIKE_REGEXPR '' FLAG 'i' THEN 1 ELSE 0 END FROM DUMMY",
        )],
        "1",
    ),
    // CONTAINS: a case-insensitive substring; `%` and `_` are text.
    (
        &[Step::Hana(
            "SELECT COUNT(*) FROM (SELECT 'Type 2 Diabetes' AS s FROM DUMMY \
             UNION ALL SELECT '50% off' AS s FROM DUMMY) AS t WHERE CONTAINS(s, 'DIAB', FUZZY(0.5))",
        )],
        "1",
    ),
    (
        &[Step::Hana(
            "SELECT COUNT(*) FROM (SELECT 'Type 2 Diabetes' AS s FROM DUMMY \
             UNION ALL SELECT '50% off' AS s FROM DUMMY) AS t WHERE CONTAINS(s, '%', FUZZY(0.5))",
        )],
        "1",
    ),
    (
        &[Step::Hana(
            "SELECT COUNT(*) FROM (SELECT 'Type 2 Diabetes' AS s FROM DUMMY \
             UNION ALL SELECT '50% off' AS s FROM DUMMY) AS t WHERE CONTAINS(s, '_', FUZZY(0.5))",
        )],
        "0",
    ),
    (
        &[Step::Hana(
            "SELECT SNIPPETS(s) FROM (SELECT 'abc' AS s FROM DUMMY) AS t \
             WHERE CONTAINS(s, 'B', FUZZY(0.5))",
        )],
        "abc",
    ),
    // Sequences.
    (
        &[
            Step::Native("CREATE TEMPORARY SEQUENCE hana_t5_seq"),
            Step::Hana("SELECT hana_t5_seq.NEXTVAL FROM DUMMY"),
            Step::Hana("SELECT hana_t5_seq.NEXTVAL FROM DUMMY"),
        ],
        "2",
    ),
    (
        &[
            Step::Native("CREATE TEMPORARY SEQUENCE hana_t5_seq"),
            Step::Hana("SELECT hana_t5_seq.NEXTVAL FROM DUMMY"),
            Step::Hana("SELECT hana_t5_seq.CURRVAL FROM DUMMY"),
        ],
        "1",
    ),
    // Local temporary tables.
    (
        &[
            Step::Hana("CREATE LOCAL TEMPORARY COLUMN TABLE \"#hana_t5\" (a INT)"),
            Step::Hana("INSERT INTO \"#hana_t5\" VALUES (7)"),
            Step::Hana("SELECT a FROM \"#hana_t5\""),
        ],
        "7",
    ),
    (
        &[
            Step::Hana("CREATE LOCAL TEMPORARY TABLE #hana_t5 (a INT)"),
            Step::Hana("INSERT INTO #hana_t5 VALUES (8)"),
            Step::Hana("SELECT a FROM #HANA_T5"),
        ],
        "8",
    ),
    (
        &[
            Step::Hana(
                "CREATE LOCAL TEMPORARY COLUMN TABLE \"#hana_t5\" AS \
                 (SELECT 1 AS a FROM DUMMY UNION ALL SELECT 2 AS a FROM DUMMY)",
            ),
            Step::Hana("SELECT SUM(a) FROM \"#hana_t5\""),
        ],
        "3",
    ),
    // Hints are dropped.
    (
        &[Step::Hana("SELECT 1 FROM DUMMY WITH HINT (NO_INLINE)")],
        "1",
    ),
    // UPSERT … WITH PRIMARY KEY inserts, then updates the row with the same key.
    (
        &[
            Step::Native("CREATE TEMPORARY TABLE upsert_t5 (\"K\" INT PRIMARY KEY, \"V\" VARCHAR)"),
            Step::Hana("UPSERT \"upsert_t5\" (\"K\", \"V\") VALUES (1, 'a') WITH PRIMARY KEY"),
            Step::Hana("UPSERT \"upsert_t5\" (\"K\", \"V\") VALUES (1, 'b') WITH PRIMARY KEY"),
            Step::Hana("UPSERT \"upsert_t5\" (\"K\", \"V\") VALUES (2, 'c') WITH PRIMARY KEY"),
            Step::Hana(
                "SELECT STRING_AGG(\"V\", ',' ORDER BY \"K\") FROM \"upsert_t5\"",
            ),
        ],
        "b,c",
    ),
    // CURRENT_USER is one value per statement: a window partitioned or ordered by it
    // spans every row, as D2E's `COUNT(1) over(partition by CURRENT_USER)` relies on.
    (
        &[Step::Hana(
            "SELECT SUM(\"gr_cnt\") FROM (SELECT a, COUNT(1) over(partition by CURRENT_USER ) as \"gr_cnt\" \
             FROM (SELECT 1 AS a FROM DUMMY UNION ALL SELECT 2 AS a FROM DUMMY \
             UNION ALL SELECT 3 AS a FROM DUMMY) AS t) AS w",
        )],
        "9",
    ),
    (
        &[Step::Hana(
            "SELECT MAX(r) FROM (SELECT RANK() OVER (ORDER BY CURRENT_USER) AS r \
             FROM (SELECT 1 AS a FROM DUMMY UNION ALL SELECT 2 AS a FROM DUMMY) AS t) AS w",
        )],
        "1",
    ),
    (
        &[Step::Hana(
            "SELECT CASE WHEN CURRENT_USER IS NULL THEN 0 ELSE 1 END FROM DUMMY",
        )],
        "1",
    ),
    // MEDIAN averages the two middle values of an even count and skips NULL.
    (
        &[Step::Hana(
            "SELECT MEDIAN(x) FROM (SELECT 1 AS x FROM DUMMY UNION ALL SELECT 2 AS x FROM DUMMY \
             UNION ALL SELECT 3 AS x FROM DUMMY UNION ALL SELECT 10 AS x FROM DUMMY \
             UNION ALL SELECT NULL AS x FROM DUMMY) AS t",
        )],
        "2.5",
    ),
    (
        &[Step::Hana(
            "SELECT MEDIAN(TO_DOUBLE(x)) FROM (SELECT 4 AS x FROM DUMMY UNION ALL SELECT 1 AS x FROM DUMMY \
             UNION ALL SELECT 9 AS x FROM DUMMY) AS t",
        )],
        "4",
    ),
    // CAST(x AS INT) of a column converts numeric text and truncates decimals.
    (
        &[Step::Hana(
            "SELECT 2000 - CAST(ar.s AS INT) FROM (SELECT '1990' AS s FROM DUMMY) AS ar",
        )],
        "10",
    ),
    (
        &[Step::Hana(
            "SELECT CAST(ar.d AS INT) FROM (SELECT -10.9 AS d FROM DUMMY) AS ar",
        )],
        "-10",
    ),
];

/// The options the scripts are translated with: the key of `upsert_t5`.
pub fn hana_options() -> sqlrender_core::TranslateOptions {
    sqlrender_core::TranslateOptions::new().with_upsert_key("upsert_t5", ["K"])
}

/// `sql` translated from HANA through `translate_from`, for a SqlRender target name.
pub fn hana_translate(sql: &str, target: &str) -> String {
    sqlrender_core::translate_from(sql, "hana", target, &hana_options())
        .unwrap_or_else(|e| panic!("{sql} -> {target}: {e}"))
}
