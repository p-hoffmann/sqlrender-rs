//! HANA SQL evaluated on PostgreSQL and DuckDB after translation by polyglot's HANA dialect.
//! Each statement returns one value; the expected value is the result HANA documents.
//!
//! Known difference: UPPER and LOWER of a TIMESTAMP column of unknown type. HANA writes seven
//! fractional digits, even when the fraction is zero (probe-upper-timestamp-col), while the
//! targets write their own shortest form. A static TIMESTAMP is Unsupported there, as in
//! TO_VARCHAR. The string form of a DOUBLE inside UPPER or LOWER is not probed.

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
    // A number column compared through UPPER, as D2E writes it; UPPER(42) is '42'
    // (probe-upper-integer-col).
    (
        "SELECT COUNT(*) FROM (SELECT 42 AS person_id FROM DUMMY) AS t \
         WHERE UPPER(person_id) = UPPER('42')",
        "1",
    ),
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
    // MEDIAN of a DOUBLE averages the two middle values of an even count and skips NULL.
    (
        &[Step::Hana(
            "SELECT MEDIAN(TO_DOUBLE(x)) FROM (SELECT 1 AS x FROM DUMMY UNION ALL SELECT 2 AS x FROM DUMMY \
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
    // CAST(x AS INT) of a column converts integer text and truncates decimals.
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

/// A probe of `fixtures/hana/probes.jsonl` with what HANA Express returned for it
/// (`fixtures/hana/probe_rows/<id>.json`).
pub struct Probe {
    pub id: String,
    pub sql: String,
    /// Statements run, as written, before and after the probe.
    pub setup: Vec<String>,
    pub teardown: Vec<String>,
    /// HANA's column types and rows; `None` where HANA rejected the probe.
    pub hana: Option<(Vec<String>, Vec<Vec<serde_json::Value>>)>,
    /// HANA's error, where it rejected the probe.
    pub hana_error: Option<String>,
}

pub fn probes() -> Vec<Probe> {
    let dir = super::fixtures_dir().join("hana");
    let lines = std::fs::read_to_string(dir.join("probes.jsonl")).expect("read probes.jsonl");
    let strings = |v: &serde_json::Value| -> Vec<String> {
        v.as_array()
            .map(|a| a.iter().map(|s| s.as_str().unwrap().to_string()).collect())
            .unwrap_or_default()
    };
    lines
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            let probe: serde_json::Value = serde_json::from_str(line).expect("probe line");
            let id = probe["id"].as_str().unwrap().to_string();
            let path = dir.join("probe_rows").join(format!("{id}.json"));
            let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
            let rows: serde_json::Value = serde_json::from_str(&text).expect("probe rows");
            let hana = (rows["status"] == "ok").then(|| {
                let types = rows["columns"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|c| c["type"].as_str().unwrap().to_string())
                    .collect();
                let values = rows["rows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| r.as_array().unwrap().clone())
                    .collect();
                (types, values)
            });
            let hana_error = rows["error"].as_str().map(str::to_string);
            Probe {
                hana_error,
                sql: probe["sql"].as_str().unwrap().to_string(),
                setup: strings(&probe["setup"]),
                teardown: strings(&probe["teardown"]),
                id,
                hana,
            }
        })
        .collect()
}

/// What a probe must do on a target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ProbeExpect {
    /// The target returns HANA's rows, or fails where HANA fails (translation may then also be
    /// `Unsupported`).
    Agrees,
    /// No verified mapping: the translation is `Unsupported`.
    Unsupported,
    /// A known difference from HANA, for the reason given (listed in the module docs of
    /// `ast::hana_dialect`): the target translates and its result differs from HANA's. Fails
    /// when it starts to agree, so the entry is not kept after a fix.
    KnownDifference(&'static str),
    /// Not compared, for the reason given.
    NotCompared(&'static str),
}

/// Probes PostgreSQL and DuckDB reproduce.
const PROBES_AGREE: &[&str] = &[
    "months-between-jan31-feb29",
    "months-between-mar31-feb29",
    "months-between-jan15-feb15",
    "months-between-jan15-mar15",
    "months-between-mar15-jan15",
    "months-between-jan31-feb01",
    "months-between-jan15-feb14",
    "months-between-ts-feb29-0900",
    "months-between-ts-feb29-1100",
    "months-between-ts-time",
    "months-between-type",
    "years-between-feb29-feb28",
    "years-between-feb29-mar01",
    "years-between-dec31-jan01",
    "years-between-jun02-jun01",
    "years-between-jun01-jun01",
    "years-between-backwards",
    "years-between-ts-time",
    "days-between-forward",
    "days-between-backward",
    "days-between-timestamps",
    "days-between-ts-backward",
    "days-between-ts-under-two",
    "days-between-ts-under-two-back",
    "days-between-ts-exact",
    "days-between-date-ts",
    "days-between-strings",
    "seconds-between-forward",
    "seconds-between-midnight",
    "seconds-between-backward",
    "seconds-between-frac",
    "seconds-between-frac-back",
    "add-days-date",
    "add-days-date-varchar",
    "add-days-date-sqltype",
    "add-months-date",
    "add-months-date-varchar",
    "add-months-date-sqltype",
    "add-years-date",
    "add-years-date-varchar",
    "add-years-date-sqltype",
    "add-months-clamp",
    "add-months-clamp-back",
    "add-months-lastday",
    "add-years-leap",
    "add-days-fraction",
    "add-days-neg-fraction",
    "add-days-fraction-1.9",
    "add-months-fraction",
    "add-years-fraction",
    "add-days-double",
    "to-varchar-date",
    "to-varchar-current-date-len",
    "to-varchar-date-fmt",
    "to-varchar-ts-fmt",
    "to-varchar-number",
    "to-varchar-decimal",
    "to-nvarchar-number",
    "to-date-fmt",
    "to-date-type",
    "to-timestamp-type",
    "to-date-nonpadded",
    "year-month-day",
    "year-type",
    "median-double-even",
    "median-double-case",
    "median-double-col",
    "cast-varchar-10.9-int",
    "cast-varchar-10-int",
    "cast-dec-10.9-int",
    "cast-neg-dec-int",
    "cast-dec-half-int",
    "cast-double-int",
    "cast-varchar-space-int",
    "cast-varchar-plus-int",
    "cast-varchar-neg-int",
    "cast-varchar-10.0-int",
    "cast-varchar-exp-int",
    "cast-varchar-col-int",
    "cast-varchar-col-ok-int",
    "cast-decimal-col-int",
    "cast-double-col-int",
    "cast-varchar-bigint-fraction",
    "to-integer-1",
    "to-integer-2",
    "to-integer-3",
    "to-integer-4",
    "to-integer-5",
    "to-integer-6",
    "to-integer-type",
    "to-integer-space",
    "to-integer-col",
    "to-integer-decimal-col",
    "to-bigint",
    "to-bigint-fraction",
    "to-double",
    "to-decimal-1",
    "to-decimal-2",
    "to-decimal-3",
    "to-decimal-4",
    "to-decimal-5",
    "to-decimal-neg-string",
    "to-decimal-num-2.555",
    "to-decimal-num-neg-2.555",
    "to-decimal-double",
    "to-decimal-string-col",
    "cast-decimal-2.555",
    "cast-varchar-decimal-2.555",
    "cast-decimal-string-col",
    "cast-decimal-neg-string-col",
    "cast-decimal-double-col",
    "cast-decimal-decimal-col",
    "upper-integer-col",
    "lower-date-col",
    "upper-decimal-col",
    "cast-nvarchar",
    "round-2.5",
    "round-neg-2.5",
    "round-2.345",
    "round-decimal-neg-digits",
    "round-double-2.5",
    "round-double-3.5",
    "round-double-0.125",
    "round-double-0.5",
    "round-double-neg-2.5",
    "round-double-2.675",
    "round-double-1.005",
    "round-double-neg-digits",
    "round-double-col",
    "round-to-double",
    "substr-0-3",
    "substr-1-3",
    "substr-neg",
    "substr-neg-2",
    "substr-2-3",
    "substr-0-nolen",
    "substr-len-0",
    "substr-neg-len",
    "substr-beyond",
    "substring-0-3",
    "left-0",
    "left-2",
    "left-over",
    "locate-basic",
    "locate-start",
    "locate-miss",
    "locate-start-miss",
    "locate-empty",
    "locate-start-0",
    "length-basic",
    "length-nonascii",
    "length-trailing-space",
    "upper-nonascii",
    "lower-nonascii",
    "ifnull-null",
    "ifnull-value",
    "concat-null",
    "empty-string-null",
    "floor-type",
    "char-65",
    "like-regexpr-flag-i",
    "like-regexpr-no-flag",
    "like-regexpr-newline",
    "like-regexpr-empty",
    "like-regexpr-unanchored",
    "like-regexpr-unanchored-2",
    "like-regexpr-anchored",
    "like-regexpr-nonascii-i",
    "like-regexpr-number",
    "like-regexpr-dot-star",
    "like-regexpr-quote",
    "not-like-regexpr",
    "like-regexpr-negclass-newline",
    "like-regexpr-dollar-newline",
    "like-regexpr-dollar-mid",
    "like-regexpr-caret-newline",
    "like-regexpr-cr",
    "like-regexpr-newline-flag-i",
    "like-regexpr-dot-star-newline",
    "like-underscore",
    "sequence-nextval-currval",
    "sequence-nextval-two-rows",
    "current-user-nonnull",
    "current-user-window",
    "order-nulls",
    "string-agg-order",
];

/// Probes without a verified mapping on PostgreSQL and DuckDB.
const PROBES_UNSUPPORTED: &[&str] = &[
    // HANA writes a TIMESTAMP with seven fractional digits.
    "add-seconds-date",
    "add-seconds-ts",
    "add-seconds-fraction",
    "add-days-timestamp-type",
    "add-days-ts-fraction",
    "add-days-ts-neg-fraction",
    "to-varchar-timestamp-frac",
    "to-varchar-timestamp-nofrac",
    "to-varchar-seconddate",
    "to-varchar-seconddate-frac",
    "to-varchar-to-timestamp",
    "to-varchar-to-timestamp-frac",
    "cast-seconddate",
    // Not mapped.
    "weekday-monday",
    "weekday-sunday",
    "dayname-monday",
    "dayofyear",
    "monthname",
    "quarter",
    "last-day",
    "isoweek",
    "week",
    "right-2",
    "mod-neg",
    "left-neg",
    "locate-start-neg",
    "locate-occurrence",
    "like-regexpr-null",
    "like-regexpr-backslash-d",
    // MEDIAN of an integer or decimal keeps the argument's type (rounded); only DOUBLE maps.
    "median-int-even",
    "median-int-even-varchar",
    "median-int-odd",
    "median-int-null",
    "median-int-2-3",
    "median-int-neg",
    "median-decimal",
    "median-decimal-scale",
    // HANA reads NEXTVAL once per row; the targets advance the sequence per call.
    "sequence-nextval-twice",
];

/// What probe `id` must do on `target` (`postgresql` or `duckdb`).
pub fn probe_expectation(id: &str, target: &str) -> ProbeExpect {
    let short = id.strip_prefix("probe-").unwrap_or(id);
    match (short, target) {
        ("current-utctimestamp-type" | "current-date-type", _) => {
            ProbeExpect::NotCompared("the value is the time of the HANA run")
        }
        // DuckDB neither enforces nor truncates a VARCHAR length.
        ("cast-nvarchar-len", "duckdb") => ProbeExpect::Unsupported,
        ("cast-nvarchar-len", _) => ProbeExpect::Agrees,
        // HANA divides integers exactly; PostgreSQL's dividend is cast to DECIMAL.
        ("integer-division" | "months-between-type-ts", _) => ProbeExpect::Agrees,
        // Known differences outside the function mappings: implicit number-to-text conversion,
        // a TIMESTAMP column of unknown type as text, CONTAINS on a derived column.
        ("integer-division-type", _) => ProbeExpect::KnownDifference(
            "HANA writes a quotient as text with six fractional digits (3.500000)",
        ),
        ("abs-floor-ceil", _) => ProbeExpect::KnownDifference(
            "HANA writes FLOOR and CEIL of a DECIMAL with one fractional digit in a concatenation",
        ),
        ("upper-timestamp-col", _) => ProbeExpect::KnownDifference(
            "HANA writes a TIMESTAMP with seven fractional digits; a column of unknown type is \
             cast as the target writes it",
        ),
        ("contains-subquery", _) => ProbeExpect::KnownDifference(
            "HANA rejects CONTAINS on a derived column; the substring mapping does not",
        ),
        (s, _) if PROBES_AGREE.contains(&s) => ProbeExpect::Agrees,
        (s, _) if PROBES_UNSUPPORTED.contains(&s) => ProbeExpect::Unsupported,
        _ => panic!("probe {id} has no expectation for {target}"),
    }
}

/// A probe on a target: rejected by the translation, failed there, or its rows.
pub enum ProbeOutcome {
    Unsupported(String),
    /// Any other translation error.
    NotTranslated(String),
    /// The database's error message (without the statement).
    Failed(String),
    Rows(Vec<Vec<Option<String>>>),
}

/// The probe translated for `target`.
pub fn probe_translation(probe: &Probe, target: &str) -> Result<String, ProbeOutcome> {
    match sqlrender_core::translate_from(&probe.sql, "hana", target, &hana_options()) {
        Ok(sql) => Ok(sql),
        Err(e @ sqlrender_core::TranslateError::Unsupported { .. }) => {
            Err(ProbeOutcome::Unsupported(e.to_string()))
        }
        Err(e) => Err(ProbeOutcome::NotTranslated(e.to_string())),
    }
}

fn same_value(hana: &serde_json::Value, column_type: &str, actual: Option<&str>) -> bool {
    let hana = match hana {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    };
    match (hana.as_deref(), actual) {
        (None, None) => true,
        (Some(hana), Some(actual)) => match column_type {
            "DOUBLE" | "REAL" | "DECIMAL" | "SMALLDECIMAL" => {
                match (hana.parse::<f64>(), actual.parse::<f64>()) {
                    (Ok(h), Ok(a)) => (h - a).abs() <= 1e-9 * h.abs().max(1.0),
                    _ => false,
                }
            }
            // A DATE stays a DATE: no time of day.
            "DATE" => hana == actual,
            _ => {
                super::exec::normalise_cell(Some(hana)) == super::exec::normalise_cell(Some(actual))
            }
        },
        _ => false,
    }
}

/// `Ok` when `outcome` is what [`probe_expectation`] asks for on `target`.
pub fn check_probe(probe: &Probe, target: &str, outcome: &ProbeOutcome) -> Result<(), String> {
    let expect = probe_expectation(&probe.id, target);
    let describe = || match outcome {
        ProbeOutcome::Unsupported(e) => format!("unsupported: {e}"),
        ProbeOutcome::NotTranslated(e) => format!("not translated: {e}"),
        ProbeOutcome::Failed(e) => format!("failed: {e}"),
        ProbeOutcome::Rows(rows) => format!("rows {rows:?}"),
    };
    let fail = |want: String| {
        Err(format!(
            "{} on {target}: want {want}, got {}",
            probe.id,
            describe()
        ))
    };
    match (expect, outcome) {
        (ProbeExpect::NotCompared(_), _) => Ok(()),
        (ProbeExpect::Unsupported, ProbeOutcome::Unsupported(_)) => Ok(()),
        (ProbeExpect::Unsupported, _) => fail("Unsupported".into()),
        (ProbeExpect::Agrees, _) => agrees(probe, target, outcome).or_else(fail),
        (
            ProbeExpect::KnownDifference(_),
            ProbeOutcome::Unsupported(_) | ProbeOutcome::NotTranslated(_),
        ) => fail("a translation (known difference)".into()),
        (ProbeExpect::KnownDifference(why), _) => match agrees(probe, target, outcome) {
            Ok(()) => fail(format!(
                "a result that differs from HANA ({why}); it agrees now: expect Agrees"
            )),
            Err(_) => Ok(()),
        },
    }
}

/// `Ok` when `outcome` is HANA's result (or its error), else what HANA gave.
fn agrees(probe: &Probe, target: &str, outcome: &ProbeOutcome) -> Result<(), String> {
    match (&probe.hana, outcome) {
        (None, ProbeOutcome::Unsupported(_)) => Ok(()),
        (None, ProbeOutcome::Failed(e)) => {
            let hana = probe.hana_error.as_deref().unwrap_or_default();
            // The only HANA errors the mappings reproduce: text that is not a number, which
            // the translation turns into a failing conversion of its own marker text.
            let wanted: &[&str] = match target {
                _ if !hana.contains("not a valid number string") => &[],
                "postgresql" => &["invalid input syntax for type", "not a valid number string"],
                _ => &["Conversion Error", "not a valid number string"],
            };
            if !wanted.is_empty() && wanted.iter().all(|w| e.contains(w)) {
                Ok(())
            } else {
                Err(format!("HANA's error ({hana})"))
            }
        }
        (None, _) => Err("an error, as on HANA".into()),
        (Some((types, want)), ProbeOutcome::Rows(rows)) => {
            let same_row = |got: &[Option<String>], want: &[serde_json::Value]| {
                got.len() == want.len()
                    && got
                        .iter()
                        .zip(want)
                        .zip(types)
                        .all(|((a, h), t)| same_value(h, t, a.as_deref()))
            };
            // Without ORDER BY the rows are compared as a multiset.
            let equal = rows.len() == want.len()
                && if probe.sql.contains("ORDER BY") {
                    rows.iter()
                        .zip(want)
                        .all(|(g, w)| same_row(g.as_slice(), w.as_slice()))
                } else {
                    let mut left: Vec<&Vec<serde_json::Value>> = want.iter().collect();
                    rows.iter().all(|g| {
                        match left
                            .iter()
                            .position(|w| same_row(g.as_slice(), w.as_slice()))
                        {
                            Some(i) => {
                                left.remove(i);
                                true
                            }
                            None => false,
                        }
                    })
                };
            if equal {
                Ok(())
            } else {
                Err(format!("HANA's {want:?} ({types:?})"))
            }
        }
        (Some((_, want)), _) => Err(format!("HANA's {want:?}")),
    }
}
