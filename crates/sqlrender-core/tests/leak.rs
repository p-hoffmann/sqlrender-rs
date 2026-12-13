//! Corpus leak test: OHDSI transforms use markers inside polyglot's tree (see the "polyglot
//! contract" section of `ast/mod.rs`). None may reach the output, and no T-SQL temp table
//! name (`#name`) may survive translation to a target with real temp tables other than the
//! T-SQL family, which keeps them.

mod common;
use common::fixtures_dir;
use serde::Deserialize;
use sqlrender_core::{
    __internal_markers, supported_dialects, translate, TargetDialect, TranslateOptions,
};

#[derive(Deserialize)]
struct Case {
    sql: String,
    dialect: String,
}

/// A realistic multi-statement OHDSI script: temp tables, CTEs, window functions, string
/// concatenation, date arithmetic, nested subqueries, `@params` and hints.
const SCRIPT: &str = r#"
IF OBJECT_ID('tempdb..#codesets', 'U') IS NOT NULL DROP TABLE #codesets;
CREATE TABLE #codesets (codeset_id INT NOT NULL, concept_id BIGINT NOT NULL);
INSERT INTO #codesets (codeset_id, concept_id)
SELECT 1 AS codeset_id, c.concept_id FROM @vocabulary_database_schema.concept c
WHERE c.concept_id IN (201826, 4193704) AND c.invalid_reason IS NULL;

--HINT DISTRIBUTE_ON_KEY(person_id)
WITH primary_events AS (
  SELECT co.person_id, co.condition_start_date AS start_date,
         ROW_NUMBER() OVER (PARTITION BY co.person_id ORDER BY co.condition_start_date) AS ordinal
  FROM @cdm_database_schema.condition_occurrence co
  JOIN #codesets cs ON cs.concept_id = co.condition_concept_id AND cs.codeset_id = 1
)
SELECT pe.person_id, pe.start_date,
       DATEADD(day, 365, pe.start_date) AS end_date,
       'cohort_' + CAST(@target_cohort_id AS VARCHAR) + '_' + CAST(pe.person_id AS VARCHAR) AS label
INTO #included_events
FROM primary_events pe
WHERE pe.ordinal = 1
  AND EXISTS (SELECT 1 FROM @cdm_database_schema.observation_period op
              WHERE op.person_id = pe.person_id
                AND DATEDIFF(day, op.observation_period_start_date, pe.start_date) >= 365);

SELECT a.person_id, a.start_date INTO #first_union FROM #included_events a
UNION ALL SELECT b.person_id, b.start_date FROM #included_events b;

CREATE CLUSTERED INDEX idx_included ON #included_events (person_id);
UPDATE STATISTICS #included_events;

WITH ranked AS (SELECT person_id, COUNT_BIG(*) AS n FROM #included_events GROUP BY person_id)
INSERT INTO @results_schema.cohort_summary (cohort_definition_id, person_count)
SELECT @target_cohort_id, COUNT_BIG(*) FROM ranked WHERE n > 0;

DELETE FROM @results_schema.cohort WHERE cohort_definition_id = @target_cohort_id;
INSERT INTO @results_schema.cohort (cohort_definition_id, subject_id, cohort_start_date, cohort_end_date)
SELECT @target_cohort_id, person_id, start_date,
       CASE WHEN end_date > GETDATE() THEN CAST(GETDATE() AS DATE) ELSE end_date END
FROM (SELECT person_id, start_date, end_date,
             MAX(end_date) OVER (PARTITION BY person_id ORDER BY start_date
                                 ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS max_end
      FROM #included_events) t
WHERE ISNULL(max_end, end_date) >= start_date;

SELECT STRING_AGG(ISNULL(label, 'x') + 'y', ',') AS labels FROM #included_events;
TRUNCATE TABLE #included_events;
DROP TABLE #included_events;
DROP TABLE #codesets;
"#;

/// The probes from the final review (CTEs under INSERT, aggregate arguments).
const PROBES: &[&str] = &[
    "WITH c AS (SELECT 'a'+b x, DATEADD(day,1,d) y, IIF(a>1,1,0) w, GETDATE() g FROM #t) \
     INSERT INTO @s.r SELECT * FROM c",
    "WITH cte AS (SELECT COUNT_BIG(*) AS n FROM #cohort_rows GROUP BY person_id) \
     INSERT INTO @results_schema.summary SELECT SUM(n) FROM cte",
    "SELECT STRING_AGG(ISNULL(a,'x') + 'y', ',') FROM #t",
    "SELECT a INTO #x FROM #t UNION SELECT b FROM #u",
    "SELECT * FROM @schema.#t",
    // Global temp names, also parameter-led and aliased (Oracle keeps `##` behind a marker).
    "SELECT ##g.a FROM ##g",
    "SELECT * FROM @s.##g",
    "SELECT * FROM @s.##g x",
    "SELECT * FROM @s.##g AS x",
    "SELECT x.a, y.b FROM @s.##g x JOIN @s.##h AS y ON x.a = y.a",
    "SELECT * FROM @s.#t x JOIN @s.##g y ON x.a = y.a",
    // `IF`: translated (`IF OBJECT_ID …`), kept on the T-SQL family, an error elsewhere.
    "IF (1=1) SELECT a INTO #t FROM b",
    "IF DATEPART(w, @d) = 1 SELECT a INTO #t FROM b",
    "IF OBJECT_ID('tempdb..##g', 'U') IS NOT NULL DROP TABLE ##g",
    "IF OBJECT_ID('tempdb..#t', 'U') IS NULL CREATE TABLE #t (a INT)",
    // `CREATE TABLE … LIKE`, which no statement pass rewrites (its markers must still go).
    "CREATE TABLE #t LIKE s;",
    "IF OBJECT_ID('tempdb..#t','U') IS NULL CREATE TABLE #t LIKE s;",
    // Boolean literals (parked while polyglot's T-SQL transform runs).
    "INSERT INTO #t (b) VALUES (TRUE); SELECT a FROM #t WHERE b = FALSE OR c = TRUE",
    "SELECT a FROM #t WHERE b IS TRUE AND c IS NOT TRUE OR d IS FALSE OR e IS NOT FALSE",
    "SELECT t.a, x.b FROM #t t LEFT JOIN LATERAL (SELECT u.b FROM u WHERE u.id = t.id) x ON TRUE",
    "SELECT * FROM (SELECT TRUE, FALSE) s",
    // Date calls kept as written (their name is marked while polyglot parses them).
    "SELECT DATEPART(w, a), DATEADD(dy, 1, b), DATEDIFF(wk, c, d) FROM #t",
];

fn corpus() -> Vec<(String, TargetDialect)> {
    let fx = common::load::<Case>("sqlrender/translate.json");
    let mut out = Vec::new();
    for c in fx.cases {
        if let Ok(t) = TargetDialect::from_name(&c.dialect) {
            if supported_dialects().contains(&t) {
                out.push((c.sql, t));
            }
        }
    }
    let exec_dir = fixtures_dir().join("exec");
    let mut scripts: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(&exec_dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "sql") {
            scripts.push(std::fs::read_to_string(path).unwrap());
        }
    }
    assert!(!scripts.is_empty(), "no exec scripts in {exec_dir:?}");
    scripts.push(SCRIPT.to_string());
    scripts.extend(PROBES.iter().map(|p| p.to_string()));
    for sql in scripts {
        for t in supported_dialects() {
            out.push((sql.clone(), *t));
        }
    }
    out
}

/// `sql` without string literals and comments.
fn code_only(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut chars = sql.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                // Skip to the closing quote; `''` is an escaped quote inside the literal.
                while let Some(d) = chars.next() {
                    if d == '\'' {
                        if chars.peek() == Some(&'\'') {
                            chars.next();
                        } else {
                            break;
                        }
                    }
                }
                out.push_str("''");
            }
            '-' if chars.peek() == Some(&'-') => {
                for d in chars.by_ref() {
                    if d == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut prev = ' ';
                for d in chars.by_ref() {
                    if prev == '*' && d == '/' {
                        break;
                    }
                    prev = d;
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// The T-SQL family keeps `#name` temp tables.
fn is_tsql(t: TargetDialect) -> bool {
    matches!(
        t,
        TargetDialect::SqlServer | TargetDialect::Pdw | TargetDialect::Synapse
    )
}

/// The T-SQL family and Redshift (whose own temp tables are `#name`) keep `#name` temp tables.
fn keeps_hash_temp_tables(t: TargetDialect) -> bool {
    is_tsql(t) || t == TargetDialect::Redshift
}

/// Whether the `#` run ending just before byte `i` follows a name character (`c##name`).
fn in_word(code: &str, i: usize) -> bool {
    code[..i]
        .trim_end_matches('#')
        .chars()
        .next_back()
        .is_some_and(|c| c.is_alphanumeric() || c == '_')
}

/// A `#name` temp table reference in code (not in a literal or comment). A `#` inside a name
/// (Oracle's common users, `c##name`) is not one.
fn temp_name(code: &str) -> Option<String> {
    let mut chars = code.char_indices().peekable();
    let mut prev: Option<char> = None;
    while let Some((i, c)) = chars.next() {
        let in_name = prev.is_some_and(|p| p.is_alphanumeric() || p == '_')
            || (prev == Some('#') && in_word(code, i));
        prev = Some(c);
        if c == '#'
            && !in_name
            && chars
                .peek()
                .is_some_and(|(_, n)| n.is_alphanumeric() || *n == '_')
        {
            // The whole `#` run: `##g` is a global temp name.
            let start = code[..i].trim_end_matches('#').len();
            let rest: String = code[start..]
                .chars()
                .take_while(|ch| *ch == '#' || ch.is_alphanumeric() || *ch == '_')
                .collect();
            return Some(rest);
        }
    }
    None
}

/// The first of the crate's internal markers (every one, whatever its prefix) in `out`,
/// else the generic `ohdsi:` prefix, which catches a marker missing from the list.
fn leaked_marker(out: &str) -> Option<&'static str> {
    __internal_markers()
        .iter()
        .copied()
        .find(|m| out.contains(m))
        .or_else(|| out.contains("ohdsi:").then_some("ohdsi:"))
}

#[test]
fn leak_check_covers_every_marker() {
    let markers = __internal_markers();
    assert!(markers.contains(&"ohdsi:concat"), "{markers:?}");
    // Redshift's temp-table stand-in has no `ohdsi:` prefix.
    assert_eq!(
        leaked_marker("SELECT * FROM ohdsi_temp__t"),
        Some("ohdsi_temp__")
    );
    assert_eq!(leaked_marker("SELECT * FROM t"), None);
    // A marker nobody listed still fails through the generic prefix.
    assert_eq!(leaked_marker("SELECT 'ohdsi:unlisted'"), Some("ohdsi:"));
}

#[test]
fn code_only_drops_literals_and_comments() {
    assert_eq!(
        code_only("SELECT '#a''#b', x -- #c\n/* #d */ FROM t"),
        "SELECT '', x \n FROM t"
    );
    assert_eq!(temp_name("SELECT '' FROM t"), None);
    assert_eq!(temp_name("SELECT a FROM #t1 x"), Some("#t1".into()));
    assert_eq!(temp_name("SELECT a FROM c##blah.t"), None);
    assert_eq!(temp_name("SELECT a FROM ##g x"), Some("##g".into()));
}

#[test]
fn no_marker_or_temp_name_leaks() {
    let opts = TranslateOptions::new().with_session_id("abcdefgh");
    let corpus = corpus();
    let mut translated = 0;
    let mut leaks = Vec::new();
    for (sql, target) in &corpus {
        let Ok(out) = translate(sql, *target, &opts) else {
            continue;
        };
        translated += 1;
        if let Some(m) = leaked_marker(&out) {
            leaks.push(format!(
                "{}: marker {m} in {out:?}\n  from {sql:?}",
                target.name()
            ));
        }
        if keeps_hash_temp_tables(*target) {
            continue;
        }
        let name = temp_name(&code_only(&out))
            // Oracle and Impala keep a global temp name (`##t`) as written, as SqlRender does.
            .filter(|n| {
                !(matches!(target, TargetDialect::Oracle | TargetDialect::Impala)
                    && n.starts_with("##"))
            });
        if let Some(name) = name {
            leaks.push(format!(
                "{}: temp name {name} in {out:?}\n  from {sql:?}",
                target.name()
            ));
        }
    }
    // The probes again with a temp emulation schema, which the emulated targets write.
    let opts = opts.with_temp_emulation_schema("ts");
    for sql in PROBES {
        for target in supported_dialects() {
            if let Some(m) = translate(sql, *target, &opts)
                .ok()
                .and_then(|out| leaked_marker(&out).map(|m| (m, out)))
            {
                leaks.push(format!(
                    "{} (schema ts): marker {} in {:?}\n  from {sql:?}",
                    target.name(),
                    m.0,
                    m.1
                ));
            }
        }
    }
    assert!(leaks.is_empty(), "{}", leaks.join("\n"));
    // The corpus must mostly translate, or this test checks little.
    assert!(
        translated * 10 >= corpus.len() * 8,
        "only {translated} of {} corpus entries translated",
        corpus.len()
    );
}

#[test]
fn realistic_script_translates_on_every_target() {
    let opts = TranslateOptions::new().with_session_id("abcdefgh");
    for t in supported_dialects() {
        let out = translate(SCRIPT, *t, &opts).unwrap_or_else(|e| panic!("{}: {e}", t.name()));
        if is_tsql(*t) {
            // T-SQL stays T-SQL.
            assert!(out.contains("UPDATE STATISTICS #included_events"), "{out}");
        } else if keeps_hash_temp_tables(*t) {
            assert!(out.contains("ANALYZE #included_events"), "{out}");
            assert!(!out.contains("COUNT_BIG"), "{out}");
        } else if *t == TargetDialect::Oracle {
            // Emulated temp tables, dropped before they are created; SqlRender writes a
            // comment for `UPDATE STATISTICS`.
            assert!(out.contains("CREATE TABLE abcdefghcodesets"), "{out}");
            assert!(
                out.contains("EXECUTE IMMEDIATE 'DROP TABLE abcdefghincluded_events'"),
                "{out}"
            );
            assert!(
                out.contains("-- ANALYZE should not be used") && !out.contains("STATISTICS"),
                "{out}"
            );
            assert!(!out.contains("COUNT_BIG"), "{out}");
        } else if *t == TargetDialect::Spark {
            // Emulated temp tables as Delta tables, dropped if they exist before they are
            // created.
            assert!(
                out.contains("CREATE TABLE abcdefghcodesets\nUSING DELTA"),
                "{out}"
            );
            assert!(
                out.contains("DROP TABLE IF EXISTS abcdefghincluded_events"),
                "{out}"
            );
            assert!(
                out.contains("ANALYZE TABLE abcdefghincluded_events COMPUTE STATISTICS"),
                "{out}"
            );
            assert!(!out.contains("COUNT_BIG"), "{out}");
        } else if *t == TargetDialect::BigQuery {
            // Emulated temp tables, dropped if they exist before they are created; SqlRender
            // writes a comment for `UPDATE STATISTICS` and `TRUNCATE` as a `DELETE`.
            assert!(out.contains("CREATE TABLE abcdefghcodesets ("), "{out}");
            assert!(
                out.contains("DROP TABLE IF EXISTS abcdefghincluded_events"),
                "{out}"
            );
            assert!(
                out.contains("-- big query does not support such functionality")
                    && !out.contains("STATISTICS"),
                "{out}"
            );
            assert!(
                out.contains("DELETE FROM abcdefghincluded_events WHERE True"),
                "{out}"
            );
            assert!(!out.contains("COUNT_BIG"), "{out}");
        } else if *t == TargetDialect::Snowflake {
            // Session-prefixed temp tables; SqlRender drops `UPDATE STATISTICS`.
            assert!(out.contains("CREATE TEMP TABLE abcdefghcodesets"), "{out}");
            assert!(
                !out.contains("ANALYZE") && !out.contains("STATISTICS"),
                "{out}"
            );
            assert!(!out.contains("COUNT_BIG"), "{out}");
        } else if *t == TargetDialect::Hive {
            // Native temp tables without a session prefix; SqlRender writes a comment for
            // `UPDATE STATISTICS` and drops `NOT NULL` from typed columns.
            assert!(
                out.contains("CREATE TEMPORARY TABLE IF NOT EXISTS codesets"),
                "{out}"
            );
            assert!(
                out.contains("-- hive does not support COMPUTE STATS")
                    && !out.contains("STATISTICS"),
                "{out}"
            );
            assert!(!out.contains("NOT NULL"), "{out}");
            assert!(!out.contains("COUNT_BIG"), "{out}");
        } else if *t == TargetDialect::Impala {
            // Emulated temp tables as Parquet tables whose statistics are computed; SqlRender writes `COMPUTE STATS` for `UPDATE STATISTICS` and drops
            // `NOT NULL` from typed columns.
            assert!(
                out.contains("CREATE TABLE abcdefghcodesets (codeset_id INT, concept_id BIGINT)")
                    && out.contains("CREATE TABLE abcdefghincluded_events STORED AS PARQUET"),
                "{out}"
            );
            assert!(
                out.contains("COMPUTE STATS abcdefghincluded_events")
                    && !out.contains("STATISTICS"),
                "{out}"
            );
            assert!(!out.contains("NOT NULL"), "{out}");
            assert!(!out.contains("COUNT_BIG"), "{out}");
        } else if *t == TargetDialect::Netezza {
            // Native temp tables (`#` dropped, `CREATE TEMP TABLE`) distributed as the hint
            // says; SqlRender writes `GENERATE STATISTICS ON` for `UPDATE STATISTICS`.
            assert!(
                out.contains("CREATE TEMP TABLE codesets (")
                    && out.contains("CREATE TEMP TABLE included_events\nAS\n")
                    && out.contains("\nDISTRIBUTE ON (person_id);"),
                "{out}"
            );
            assert!(
                out.contains("GENERATE STATISTICS ON included_events") && !out.contains("ANALYZE"),
                "{out}"
            );
            assert!(!out.contains("COUNT_BIG"), "{out}");
        } else if *t == TargetDialect::Iris {
            // Emulated temp tables as global temporary tables, dropped if they exist before
            // `CREATE TABLE #t (…)`; SqlRender writes `TUNE TABLE` for `UPDATE STATISTICS`.
            assert!(
                out.contains(
                    "DROP TABLE IF EXISTS abcdefghcodesets;\n\
                     CREATE GLOBAL TEMPORARY TABLE abcdefghcodesets ("
                ) && out.contains("CREATE GLOBAL TEMPORARY TABLE abcdefghincluded_events AS"),
                "{out}"
            );
            assert!(
                out.contains("TUNE TABLE abcdefghincluded_events") && !out.contains("STATISTICS"),
                "{out}"
            );
            assert!(out.contains("GROUP BY %EXACT(person_id)"), "{out}");
            assert!(!out.contains("COUNT_BIG"), "{out}");
        } else {
            assert!(out.contains("ANALYZE included_events"), "{out}");
            assert!(!out.contains("COUNT_BIG"), "{out}");
        }
    }
}

/// A quoted column named `@x` is a column, not an unrendered parameter, on every target
/// (DuckDB reads any `@`-led column as its absolute-value operator, Spark, Hive and Impala as a
/// `${x}` variable; see `spelling.rs`),
/// including inside the containers some traversals skip (a CTE under `INSERT`, `||`).
#[test]
fn quoted_at_columns_stay_columns() {
    let opts = TranslateOptions::new().with_session_id("abcdefgh");
    let quoted = |out: &str, name: &str| {
        out.contains(&format!("\"{name}\""))
            || out.contains(&format!("[{name}]"))
            || out.contains(&format!("`{name}`"))
    };
    for t in supported_dialects() {
        for sql in [
            "SELECT \"@x\", [@y] FROM t",
            "WITH c AS (SELECT [@x] AS a, 'p' + \"@y\" AS b FROM t) INSERT INTO s SELECT * FROM c",
        ] {
            let out = translate(sql, *t, &opts).unwrap_or_else(|e| panic!("{}: {e}", t.name()));
            let ctx = format!("{}: {sql} -> {out}", t.name());
            assert!(quoted(&out, "@x") && quoted(&out, "@y"), "{ctx}");
            assert!(!out.to_ascii_uppercase().contains("ABS"), "{ctx}");
            assert_eq!(leaked_marker(&out), None, "{ctx}");
        }
    }
}

/// An `IF <condition> <statement>` that no rule translates is an error naming `IF` and the
/// target on every target but the T-SQL family, which keeps it; the `IF OBJECT_ID …` forms
/// SqlRender rewrites still translate everywhere.
#[test]
fn untranslatable_if_is_an_error() {
    let opts = TranslateOptions::new().with_session_id("abcdefgh");
    for t in supported_dialects() {
        let got = translate("IF (1=1) SELECT a INTO #t FROM b;", *t, &opts);
        if is_tsql(*t) {
            assert!(got.is_ok(), "{}: {got:?}", t.name());
        } else {
            let err = got.expect_err(t.name()).to_string();
            assert!(err.contains("`IF") && err.contains(t.name()), "{err}");
        }
        for sql in [
            "IF OBJECT_ID('t', 'U') IS NOT NULL DROP TABLE t;",
            "IF OBJECT_ID('t', 'U') IS NULL CREATE TABLE t (a INT);",
        ] {
            let out = translate(sql, *t, &opts);
            assert!(out.is_ok(), "{}: {sql}: {out:?}", t.name());
        }
    }
}
