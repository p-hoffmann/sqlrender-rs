//! The structure of the crate's sources.

use std::path::{Path, PathBuf};

/// The Exact walker (`src/ast/exact/`) is generic: no code line names an engine or a dialect.
/// What an engine does is data (`engine/semantics/*`, `engine/overrides.rs`), read through the
/// pair's rules. Comments may name engines.
#[test]
fn walker_names_no_engine() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ast/exact");
    let mut files = Vec::new();
    rust_files(&dir, &mut files);
    files.sort();
    assert!(!files.is_empty(), "{dir:?} has no .rs file");
    let mut found = Vec::new();
    for path in &files {
        let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        for (i, line) in text.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            let lower = line.to_lowercase();
            for word in [
                "hana",
                "duckdb",
                "postgres",
                "tsql",
                "dialecttype::",
                // Engine-only spellings (not `alphanum`, `regexp_matches` or `tinyint`: the
                // walker's own names and messages contain them).
                "nvarchar",
                "seconddate",
                "smalldecimal",
                "hugeint",
                "like_regexpr",
                "days_between",
            ] {
                if lower.contains(word) {
                    found.push(format!(
                        "{}:{}: {word}: {}",
                        path.display(),
                        i + 1,
                        line.trim()
                    ));
                }
            }
        }
    }
    assert!(
        found.is_empty(),
        "engine names in the walker:\n{}",
        found.join("\n")
    );
}

/// The Exact walker (`src/ast/exact/`) spells no call of an engine: polyglot writes each
/// construct in the target's spelling (`polyglot_sql::dialects::normalize_pair`, and
/// `regex_match` and `text_concat` for the calls of the checks the walker builds). The walker
/// only keeps, wraps (casts, parentheses, `NULLS`, `COLLATE`) or drops the nodes it reads: no
/// code line builds a call by name (`Function::new(`) or a regular expression's spelling
/// (`source_name:`, `RegexOptions {`), and no `Function { … }` or `RegexOptions { … }` holds an
/// upper-case SQL name (a string literal of `[A-Z_]{3,}`).
#[test]
fn walker_builds_no_spelling() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ast/exact");
    let mut files = Vec::new();
    rust_files(&dir, &mut files);
    files.sort();
    assert!(!files.is_empty(), "{dir:?} has no .rs file");
    let mut found = Vec::new();
    for path in &files {
        let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        // Comment lines blanked, so that line numbers stay.
        let code: Vec<&str> = text
            .lines()
            .map(|l| {
                if l.trim_start().starts_with("//") {
                    ""
                } else {
                    l
                }
            })
            .collect();
        for (i, line) in code.iter().enumerate() {
            for token in ["Function::new(", "source_name:", "RegexOptions {"] {
                if line.contains(token) {
                    found.push(format!(
                        "{}:{}: {token}: {}",
                        path.display(),
                        i + 1,
                        line.trim()
                    ));
                }
            }
        }
        let code = code.join("\n");
        for (at, block) in constructions(&code, &["Function", "RegexOptions"]) {
            for name in upper_case_literals(block) {
                found.push(format!(
                    "{}:{}: \"{name}\" in: {}",
                    path.display(),
                    code[..at].matches('\n').count() + 1,
                    block.lines().next().unwrap_or("").trim()
                ));
            }
        }
    }
    assert!(
        found.is_empty(),
        "spelling in the walker:\n{}",
        found.join("\n")
    );
}

/// Each `Name { … }` of one of `names` in `code` (the name not part of a longer identifier),
/// from the name to its closing brace, with its byte offset.
fn constructions<'a>(code: &'a str, names: &[&str]) -> Vec<(usize, &'a str)> {
    let mut out = Vec::new();
    for name in names {
        let open = format!("{name} {{");
        let mut from = 0;
        while let Some(i) = code[from..].find(&open) {
            let at = from + i;
            from = at + open.len();
            let part_of_name = code[..at]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
            if part_of_name {
                continue;
            }
            let mut depth = 0usize;
            let mut end = code.len();
            for (j, c) in code[at..].char_indices() {
                match c {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            end = at + j + 1;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            out.push((at, &code[at..end]));
        }
    }
    out
}

/// The string literals in `code` of three or more upper-case ASCII letters and `_`.
fn upper_case_literals(code: &str) -> Vec<&str> {
    code.split('"')
        .skip(1)
        .step_by(2)
        .filter(|s| s.len() >= 3 && s.bytes().all(|b| b.is_ascii_uppercase() || b == b'_'))
        .collect()
}

/// The `.rs` files under `dir`, its subdirectories included.
fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{dir:?}: {e}")) {
        let path = entry.expect("a directory entry").path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|x| x == "rs") {
            out.push(path);
        }
    }
}
