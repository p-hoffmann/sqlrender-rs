//! The deepest statements polyglot's complexity guard accepts translate on a thread with a
//! small stack, for every supported target: the core and polyglot grow the stack
//! (`src/stack.rs`), so a caller's thread size (a JVM thread, R's main thread) cannot turn deep
//! SQL into a stack overflow, which would abort the process.

use sqlrender_core::{
    supported_dialects, translate, TranslateError, TranslateOptions, __STACK_RED_ZONE,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// The deepest `CASE` nesting the guard accepts (511 gives `E_GUARD_AST_DEPTH_EXCEEDED`).
const MAX_CASE: usize = 510;
/// The deepest parenthesis nesting the guard accepts (512 gives `E_GUARD_…`).
const MAX_PARENS: usize = 511;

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
