//! The deepest statements polyglot's complexity guard accepts translate on a thread with a
//! small stack, for every supported target and for the DuckDB → HANA pushdown
//! (`translate_duckdb_to_hana`): the core and polyglot grow the stack
//! (`src/stack.rs`), so a caller's thread size (a JVM thread, R's main thread) cannot turn deep
//! SQL into a stack overflow, which would abort the process.

use sqlrender_core::{
    supported_dialects, translate, translate_duckdb_to_hana, HanaCatalog, HanaColumn, HanaTable,
    TranslateError, TranslateOptions, __STACK_RED_ZONE,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// The deepest `CASE` nesting the guard accepts (511 gives `E_GUARD_AST_DEPTH_EXCEEDED`).
const MAX_CASE: usize = 510;
/// The deepest parenthesis nesting the guard accepts (512 gives `E_GUARD_…`).
const MAX_PARENS: usize = 511;

/// The deepest `CASE` nesting the guard accepts in [`nested_case_over_person`], which the
/// guard counts one level deeper than [`nested_case`] (`MAX_CASE` gives
/// `E_GUARD_AST_DEPTH_EXCEEDED: value 513`).
const MAX_PUSHDOWN_CASE: usize = MAX_CASE - 1;
/// The deepest parenthesis nesting the guard accepts in [`nested_parens_over_person`].
const MAX_PUSHDOWN_PARENS: usize = MAX_PARENS - 1;

const SMALL_STACK: usize = 256 * 1024;
/// Just more than the red zone: the core does not switch stacks when it enters polyglot, so
/// only polyglot's own growth keeps the translation on this thread from overflowing.
const RED_ZONE_PLUS_1_MIB: usize = __STACK_RED_ZONE + 1024 * 1024;
/// Enough that neither the core nor polyglot ever switches stacks on it.
const LARGE_STACK: usize = 512 * 1024 * 1024;

type Results = Vec<(String, Result<String, TranslateError>)>;

fn nested_case(depth: usize) -> String {
    let mut s = String::from("1");
    for _ in 0..depth {
        s = format!("CASE WHEN a = 1 THEN {s} ELSE 0 END");
    }
    format!("SELECT {s} FROM t;")
}

fn nested_parens(depth: usize) -> String {
    format!("SELECT {}1{} FROM t;", "(".repeat(depth), ")".repeat(depth))
}

/// The translation of `sql` for every supported target, on a thread with `stack` bytes.
fn translate_all(sql: &str, stack: usize) -> Results {
    let sql = sql.to_string();
    std::thread::Builder::new()
        .stack_size(stack)
        .spawn(move || {
            supported_dialects()
                .iter()
                .map(|d| {
                    let out = translate(&sql, *d, &TranslateOptions::default());
                    (d.name().to_string(), out)
                })
                .collect()
        })
        .unwrap()
        .join()
        .unwrap()
}

/// [`translate_all`] on [`LARGE_STACK`], computed once per statement.
fn reference(sql: &str) -> Arc<Results> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<Results>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(r) = cache.lock().unwrap().get(sql) {
        return r.clone();
    }
    let r = Arc::new(translate_all(sql, LARGE_STACK));
    cache.lock().unwrap().insert(sql.to_string(), r.clone());
    r
}

/// `sql` translates on a thread of `stack` bytes for every target, as on [`LARGE_STACK`],
/// keeping all `depth` levels of `marker`.
fn assert_translates_on(stack: usize, sql: &str, marker: &str, depth: usize) {
    let out = translate_all(sql, stack);
    let large = reference(sql);
    assert_eq!(out.len(), 17);
    for ((name, out), (_, reference)) in out.iter().zip(large.iter()) {
        let out = out
            .as_ref()
            .unwrap_or_else(|e| panic!("{name}: rejected at the guard's maximum depth: {e}"));
        assert!(
            Ok(out) == reference.as_ref(),
            "{name}: differs from the large stack's"
        );
        // BigQuery lower-cases keywords.
        let count = out.to_ascii_uppercase().matches(marker).count();
        assert!(count >= depth, "{name}: {count} of {depth} levels kept");
    }
}

fn assert_guard_rejects(sql: &str) {
    for (name, out) in translate_all(sql, SMALL_STACK) {
        match out {
            Err(TranslateError::Engine(m)) => assert!(m.contains("E_GUARD_"), "{name}: {m}"),
            other => panic!("{name}: expected the depth guard's error, got {other:?}"),
        }
    }
}

#[test]
fn deepest_nested_case_translates_on_a_small_stack() {
    assert_translates_on(SMALL_STACK, &nested_case(MAX_CASE), "CASE", MAX_CASE);
}

#[test]
fn deepest_nested_parentheses_translate_on_a_small_stack() {
    assert_translates_on(SMALL_STACK, &nested_parens(MAX_PARENS), "(", MAX_PARENS);
}

#[test]
fn deepest_nested_case_translates_on_the_red_zone_plus_1_mib() {
    assert_translates_on(
        RED_ZONE_PLUS_1_MIB,
        &nested_case(MAX_CASE),
        "CASE",
        MAX_CASE,
    );
}

#[test]
fn deepest_nested_parentheses_translate_on_the_red_zone_plus_1_mib() {
    assert_translates_on(
        RED_ZONE_PLUS_1_MIB,
        &nested_parens(MAX_PARENS),
        "(",
        MAX_PARENS,
    );
}

#[test]
fn one_level_deeper_is_the_guard_error() {
    assert_guard_rejects(&nested_case(MAX_CASE + 1));
    assert_guard_rejects(&nested_parens(MAX_PARENS + 1));
}

/// Terms in the long AND and OR chains: far more than the depth guard's limit, which does not
/// count AND/OR nesting. Polyglot's parser builds such a chain as a balanced tree (about 16
/// levels for 50,000 terms); these tests fail if a chain ever becomes as deep as it is long on
/// the way through any target's transforms, generation or drop.
const CHAIN_TERMS: usize = 50_000;

/// `a = 0 <op> a = 1 <op> …` with `terms` terms; `comment` goes before the first connector.
fn chain(op: &str, terms: usize, comment: &str) -> String {
    let conds: Vec<String> = (0..terms).map(|i| format!("a = {i}")).collect();
    let rest = conds[1..].join(&format!(" {op} "));
    format!("SELECT a FROM t WHERE {}{comment} {op} {rest};", conds[0])
}

/// A long `op` chain translates on a thread of [`RED_ZONE_PLUS_1_MIB`] for every target,
/// keeping every term. A `comment` on a connector does not stop the parser from rebalancing
/// the chain (polyglot fork 9bc3685), so it stays about as shallow as without one.
fn assert_long_chain_translates(op: &str, comment: &str) {
    let sql = chain(op, CHAIN_TERMS, comment);
    for (name, out) in translate_all(&sql, RED_ZONE_PLUS_1_MIB) {
        let out = out.unwrap_or_else(|e| panic!("{name}: {e}"));
        let count = out.to_ascii_uppercase().matches(&format!(" {op} ")).count();
        assert_eq!(count, CHAIN_TERMS - 1, "{name}: terms kept");
    }
}

#[test]
fn long_and_chain_translates_on_the_red_zone_plus_1_mib() {
    assert_long_chain_translates("AND", "");
}

#[test]
fn long_or_chain_translates_on_the_red_zone_plus_1_mib() {
    assert_long_chain_translates("OR", "");
}

#[test]
fn long_and_chain_with_a_block_comment_translates_on_the_red_zone_plus_1_mib() {
    assert_long_chain_translates("AND", " /* c */");
}

#[test]
fn long_and_chain_with_a_line_comment_translates_on_the_red_zone_plus_1_mib() {
    assert_long_chain_translates("AND", " --c\n");
}

#[test]
fn long_or_chain_with_a_block_comment_translates_on_the_red_zone_plus_1_mib() {
    assert_long_chain_translates("OR", " /* c */");
}

#[test]
fn long_or_chain_with_a_line_comment_translates_on_the_red_zone_plus_1_mib() {
    assert_long_chain_translates("OR", " --c\n");
}

/// `f` on a new thread of `stack` bytes.
fn on_thread<T: Send + 'static>(stack: usize, f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(stack)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap()
}

/// `INSERT INTO t (b) …` whose one value is `value(depth)`, as `VALUES` or as a query.
fn deep_insert(values: bool, depth: usize, value: fn(usize) -> String) -> String {
    let v = value(depth);
    if values {
        format!("INSERT INTO t (b) VALUES ({v});")
    } else {
        format!("INSERT INTO t (b) SELECT {v} FROM s;")
    }
}

fn case_value(depth: usize) -> String {
    let mut s = String::from("1");
    for _ in 0..depth {
        s = format!("CASE WHEN a = 1 THEN {s} ELSE 0 END");
    }
    s
}

fn paren_value(depth: usize) -> String {
    format!("{}1{}", "(".repeat(depth), ")".repeat(depth))
}

/// The Spark INSERT rewrite at the deepest nesting the guard accepts inside an INSERT (within
/// a few levels of the `SELECT` maximum) runs on a thread of [`RED_ZONE_PLUS_1_MIB`] as on
/// [`LARGE_STACK`]: parsing, wrapping, generating and dropping the tree.
fn assert_spark_insert_on_small_stack(values: bool, max: usize, value: fn(usize) -> String) {
    let columns = |_: &str| Some(vec!["a".to_string(), "b".to_string()]);
    let depth = (max - 8..=max)
        .rev()
        .find(|d| {
            let sql = deep_insert(values, *d, value);
            on_thread(LARGE_STACK, move || {
                sqlrender_core::spark_insert_targets(&sql).map(|t| t.len()) == Ok(1)
            })
        })
        .unwrap_or_else(|| panic!("no INSERT within 8 levels of {max} is rewritten"));
    let sql = deep_insert(values, depth, value);
    let run = move |stack: usize| {
        let sql = sql.clone();
        on_thread(stack, move || {
            let targets = sqlrender_core::spark_insert_targets(&sql);
            let out = sqlrender_core::spark_handle_insert(&sql, &columns);
            (targets, out)
        })
    };
    let (targets, out) = run(RED_ZONE_PLUS_1_MIB);
    assert_eq!(targets, Ok(vec!["t".to_string()]), "depth {depth}");
    let out = out.unwrap_or_else(|e| panic!("depth {depth}: {e}"));
    assert!(out.starts_with("INSERT INTO t VALUES (NULL, ") || out.contains("cte_wrapper"));
    assert_eq!(Ok(out), run(LARGE_STACK).1, "depth {depth}");
}

#[test]
fn deepest_spark_insert_values_rewrite_on_the_red_zone_plus_1_mib() {
    assert_spark_insert_on_small_stack(true, MAX_CASE, case_value);
    assert_spark_insert_on_small_stack(true, MAX_PARENS, paren_value);
}

#[test]
fn deepest_spark_insert_query_rewrite_on_the_red_zone_plus_1_mib() {
    assert_spark_insert_on_small_stack(false, MAX_CASE, case_value);
    assert_spark_insert_on_small_stack(false, MAX_PARENS, paren_value);
}

/// The one HANA table of the DuckDB → HANA cases: `CDM.PERSON (PERSON_ID INTEGER)`.
struct PersonCatalog;

impl HanaCatalog for PersonCatalog {
    fn schema(&self, name: &str) -> Option<String> {
        name.eq_ignore_ascii_case("cdm").then(|| "CDM".to_string())
    }

    fn table(&self, schema: &str, name: &str) -> Option<HanaTable> {
        (schema == "CDM" && name.eq_ignore_ascii_case("person")).then(|| HanaTable {
            name: "PERSON".to_string(),
            columns: vec![HanaColumn {
                name: "PERSON_ID".to_string(),
                data_type: "INTEGER".to_string(),
            }],
        })
    }
}

/// `SELECT <value(depth)> FROM h.cdm.person`, over the column `person_id`.
fn duckdb_select(value: String) -> String {
    format!("SELECT {value} FROM h.cdm.person")
}

fn nested_case_over_person(depth: usize) -> String {
    let mut s = String::from("person_id");
    for _ in 0..depth {
        s = format!("CASE WHEN person_id = 1 THEN {s} ELSE 0 END");
    }
    duckdb_select(s)
}

fn nested_parens_over_person(depth: usize) -> String {
    duckdb_select(format!(
        "{}person_id{}",
        "(".repeat(depth),
        ")".repeat(depth)
    ))
}

/// The DuckDB → HANA pushdown of `sql` on a thread of `stack` bytes.
fn pushdown_on(stack: usize, sql: &str) -> Result<String, TranslateError> {
    let sql = sql.to_string();
    on_thread(stack, move || {
        translate_duckdb_to_hana(&sql, "h", None, &PersonCatalog).map(|p| p.sql)
    })
}

/// `sql` is pushed down on a thread of `stack` bytes as on [`LARGE_STACK`]: translated, all
/// `depth` levels of `marker` kept (never a stack overflow, which would abort the process).
fn assert_pushdown_on(stack: usize, sql: &str, marker: &str, depth: usize) {
    let out = pushdown_on(stack, sql);
    assert_eq!(
        out,
        pushdown_on(LARGE_STACK, sql),
        "differs from the large stack's"
    );
    let out = out.unwrap_or_else(|e| panic!("not translated at the guard's maximum depth: {e}"));
    let count = out.to_ascii_uppercase().matches(marker).count();
    assert!(count >= depth, "{count} of {depth} levels kept");
}

#[test]
fn deepest_nested_case_pushes_down_to_hana_on_a_small_stack() {
    assert_pushdown_on(
        SMALL_STACK,
        &nested_case_over_person(MAX_PUSHDOWN_CASE),
        "CASE",
        MAX_PUSHDOWN_CASE,
    );
}

#[test]
fn deepest_nested_parentheses_push_down_to_hana_on_a_small_stack() {
    assert_pushdown_on(
        SMALL_STACK,
        &nested_parens_over_person(MAX_PUSHDOWN_PARENS),
        "(",
        MAX_PUSHDOWN_PARENS,
    );
}

#[test]
fn deepest_nested_case_pushes_down_to_hana_on_the_red_zone_plus_1_mib() {
    assert_pushdown_on(
        RED_ZONE_PLUS_1_MIB,
        &nested_case_over_person(MAX_PUSHDOWN_CASE),
        "CASE",
        MAX_PUSHDOWN_CASE,
    );
}

#[test]
fn deepest_nested_parentheses_push_down_to_hana_on_the_red_zone_plus_1_mib() {
    assert_pushdown_on(
        RED_ZONE_PLUS_1_MIB,
        &nested_parens_over_person(MAX_PUSHDOWN_PARENS),
        "(",
        MAX_PUSHDOWN_PARENS,
    );
}

#[test]
fn one_level_deeper_is_declined_by_the_pushdown_guard() {
    for sql in [
        nested_case_over_person(MAX_PUSHDOWN_CASE + 1),
        nested_parens_over_person(MAX_PUSHDOWN_PARENS + 1),
    ] {
        match pushdown_on(SMALL_STACK, &sql) {
            Err(TranslateError::Engine(m)) => assert!(m.contains("E_GUARD_"), "{m}"),
            other => panic!("expected the depth guard's error, got {other:?}"),
        }
    }
}

/// `CDM.PERSON(PERSON_ID INTEGER, B BIGINT, NAME NVARCHAR)`.
struct TextCatalog;

impl HanaCatalog for TextCatalog {
    fn schema(&self, name: &str) -> Option<String> {
        name.eq_ignore_ascii_case("cdm").then(|| "CDM".to_string())
    }

    fn table(&self, schema: &str, name: &str) -> Option<HanaTable> {
        let column = |name: &str, data_type: &str| HanaColumn {
            name: name.to_string(),
            data_type: data_type.to_string(),
        };
        (schema == "CDM" && name.eq_ignore_ascii_case("person")).then(|| HanaTable {
            name: "PERSON".to_string(),
            columns: vec![
                column("PERSON_ID", "INTEGER"),
                column("B", "BIGINT"),
                column("NAME", "NVARCHAR"),
            ],
        })
    }
}

/// The DuckDB → HANA pushdown of `sql` over [`TextCatalog`], failing the test unless it
/// returns within 30 seconds.
fn pushdown_text(sql: &str) -> Result<String, TranslateError> {
    let sql = sql.to_string();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .stack_size(LARGE_STACK)
        .spawn(move || {
            let out = translate_duckdb_to_hana(&sql, "h", None, &TextCatalog).map(|p| p.sql);
            let _ = tx.send(out);
        })
        .unwrap();
    rx.recv_timeout(std::time::Duration::from_secs(30))
        .expect("the pushdown returns within 30 seconds")
}

/// `lower` nested `depth` times around `name`.
fn nested_lower(depth: usize) -> String {
    let mut s = String::from("name");
    for _ in 0..depth {
        s = format!("lower({s})");
    }
    duckdb_select(s)
}

/// Each operand of a `/` is walked once, for the division as written and the checked one: a
/// chain of 40 divisions (each by a column, so each checked) is declined at once, where two
/// walks of each would take 2^40.
#[test]
fn chained_divisions_are_walked_once() {
    let mut s = String::from("person_id");
    for _ in 0..40 {
        s = format!("{s} / b");
    }
    match pushdown_text(&duckdb_select(s)) {
        Err(TranslateError::Unsupported { construct, .. }) => assert!(
            construct.contains("/ other than of an integer by a positive integer literal"),
            "{construct}"
        ),
        other => panic!("{other:?}"),
    }
    // One division by a column is still checked.
    let one = pushdown_text(&duckdb_select("person_id / b".to_string())).unwrap();
    assert!(one.contains("CASE WHEN"), "{one}");
}

/// Nested `lower`s write their operand once: 20 of them translate, their text growing by
/// `LOWER()` at each, where checking each would write the column 4^20 times. Through other
/// calls a third checked `lower` declines.
#[test]
fn nested_lowers_write_their_operand_once() {
    let one = pushdown_text(&nested_lower(1)).unwrap();
    let twenty = pushdown_text(&nested_lower(20)).unwrap();
    assert!(
        twenty.len() <= one.len() + 19 * "LOWER()".len(),
        "{} of {}: {twenty}",
        twenty.len(),
        one.len()
    );
    assert_eq!(
        one.matches("LIKE_REGEXPR").count(),
        twenty.matches("LIKE_REGEXPR").count()
    );
    let sql = duckdb_select("lower(trim(lower(trim(lower(name)))))".to_string());
    match pushdown_text(&sql) {
        Err(TranslateError::Unsupported { construct, .. }) => assert!(
            construct.contains("lower of a lower of a lower"),
            "{construct}"
        ),
        other => panic!("{other:?}"),
    }
}
