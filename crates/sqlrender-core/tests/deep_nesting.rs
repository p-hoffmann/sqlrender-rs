//! The deepest statements polyglot's complexity guard accepts translate on a thread with a
//! small stack, for every supported target: the core grows its own stack (`src/stack.rs`), so
//! a caller's thread size (a JVM thread, R's main thread) cannot turn deep SQL into a stack
//! overflow, which would abort the process.

use sqlrender_core::{supported_dialects, translate, TranslateError, TranslateOptions};

/// The deepest `CASE` nesting the guard accepts (511 gives `E_GUARD_AST_DEPTH_EXCEEDED`).
const MAX_CASE: usize = 510;
/// The deepest parenthesis nesting the guard accepts (512 gives `E_GUARD_…`).
const MAX_PARENS: usize = 511;

const SMALL_STACK: usize = 256 * 1024;
/// Enough that the core never switches stacks on it (more than its largest red zone).
const LARGE_STACK: usize = 512 * 1024 * 1024;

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
fn translate_all(sql: &str, stack: usize) -> Vec<(String, Result<String, TranslateError>)> {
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

fn assert_translates_on_small_stack(sql: &str, marker: &str, depth: usize) {
    let small = translate_all(sql, SMALL_STACK);
    let large = translate_all(sql, LARGE_STACK);
    assert_eq!(small.len(), 17);
    for ((name, out), (_, reference)) in small.iter().zip(&large) {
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
    assert_translates_on_small_stack(&nested_case(MAX_CASE), "CASE", MAX_CASE);
}

#[test]
fn deepest_nested_parentheses_translate_on_a_small_stack() {
    assert_translates_on_small_stack(&nested_parens(MAX_PARENS), "(", MAX_PARENS);
}

#[test]
fn one_level_deeper_is_the_guard_error() {
    assert_guard_rejects(&nested_case(MAX_CASE + 1));
    assert_guard_rejects(&nested_parens(MAX_PARENS + 1));
}
