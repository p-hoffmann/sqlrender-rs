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
                "oracle",
                "sqlserver",
                "mssql",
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
            // A variant of the `Engine` enum (case kept: `crate::engine::` paths are the
            // walker's own imports).
            if line.contains("Engine::") {
                found.push(format!(
                    "{}:{}: Engine::: {}",
                    path.display(),
                    i + 1,
                    line.trim()
                ));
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
/// (`source_name:`, `RegexOptions {`), and no `Function { … }`, `RegexpFunc { … }` or
/// `RegexOptions { … }` holds an upper-case SQL name (a string literal of `[A-Z_]{3,}`).
/// Comments and the text of string and raw string literals are set aside before the tokens are
/// matched, so a token in them neither hides a match nor triggers one.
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
        let (code, literals) = scan(&text);
        let line_of = |at: usize| code[..at].matches('\n').count() + 1;
        for token in ["Function::new(", "source_name:", "RegexOptions {"] {
            for (at, _) in code.match_indices(token) {
                found.push(format!(
                    "{}:{}: {token}: {}",
                    path.display(),
                    line_of(at),
                    text.lines().nth(line_of(at) - 1).unwrap_or("").trim()
                ));
            }
        }
        for (at, block) in constructions(&code, &["Function", "RegexpFunc", "RegexOptions"]) {
            for (_, name) in literals
                .iter()
                .filter(|(l, name)| (at..at + block.len()).contains(l) && upper_case(name))
            {
                found.push(format!(
                    "{}:{}: \"{name}\" in: {}",
                    path.display(),
                    line_of(at),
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

/// `text` with its comments (`//` and nested `/* */`) and the text of its string and raw string
/// literals blanked (newlines and the length kept, so that offsets and lines stay), and each
/// literal's text with its offset in `text`.
fn scan(text: &str) -> (String, Vec<(usize, String)>) {
    let b = text.as_bytes();
    let mut code = b.to_vec();
    let mut literals = Vec::new();
    let blank = |code: &mut Vec<u8>, from: usize, to: usize| {
        for c in &mut code[from..to] {
            if *c != b'\n' {
                *c = b' ';
            }
        }
    };
    let ident = |i: usize| i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
    let mut i = 0;
    while i < b.len() {
        if b[i..].starts_with(b"//") {
            let end = b[i..]
                .iter()
                .position(|&c| c == b'\n')
                .map_or(b.len(), |n| i + n);
            blank(&mut code, i, end);
            i = end;
        } else if b[i..].starts_with(b"/*") {
            let mut depth = 0;
            let mut j = i;
            while j < b.len() {
                if b[j..].starts_with(b"/*") {
                    depth += 1;
                    j += 2;
                } else if b[j..].starts_with(b"*/") {
                    depth -= 1;
                    j += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    j += 1;
                }
            }
            blank(&mut code, i, j);
            i = j;
        } else if b[i] == b'r' && !ident(i) && raw_open(&b[i..]).is_some() {
            let hashes = raw_open(&b[i..]).expect("checked");
            let start = i + 2 + hashes;
            let close = [b"\"".as_slice(), "#".repeat(hashes).as_bytes()].concat();
            let end = text[start..]
                .find(std::str::from_utf8(&close).expect("ascii"))
                .map_or(b.len(), |n| start + n);
            literals.push((start, text[start..end].to_string()));
            blank(&mut code, start, end);
            i = (end + close.len()).min(b.len());
        } else if b[i] == b'"' {
            let start = i + 1;
            let mut j = start;
            while j < b.len() && b[j] != b'"' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            let end = j.min(b.len());
            literals.push((start, text[start..end].to_string()));
            blank(&mut code, start, end);
            i = end + 1;
        } else if b[i] == b'\'' {
            // A character literal (`'"'`, `'\\''`), unless it is a lifetime.
            let len = if b.get(i + 1) == Some(&b'\\') {
                b[i + 3..].iter().position(|&c| c == b'\'').map(|n| n + 4)
            } else {
                text[i + 1..]
                    .chars()
                    .next()
                    .filter(|_| text[i + 1..].chars().nth(1) == Some('\''))
                    .map(|c| c.len_utf8() + 2)
            };
            match len {
                Some(len) => {
                    blank(&mut code, i + 1, i + len - 1);
                    i += len;
                }
                None => i += 1,
            }
        } else {
            i += 1;
        }
    }
    (
        String::from_utf8(code).expect("blanking keeps UTF-8"),
        literals,
    )
}

/// The number of `#` of a raw string's opening (`r"`, `r#"`) at the start of `b`.
fn raw_open(b: &[u8]) -> Option<usize> {
    let hashes = b[1..].iter().take_while(|&&c| c == b'#').count();
    (b.get(1 + hashes) == Some(&b'"')).then_some(hashes)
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

/// Whether `s` is three or more upper-case ASCII letters and `_`.
fn upper_case(s: &str) -> bool {
    s.len() >= 3 && s.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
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
