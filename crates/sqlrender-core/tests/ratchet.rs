mod common;
use common::{ignore_spaces, ratchet, ratchet_gated};
use std::path::PathBuf;

fn tmp(name: &str, body: Option<&str>) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "sqlrender-ratchet-{}-{name}.toml",
        std::process::id()
    ));
    match body {
        Some(b) => std::fs::write(&p, b).unwrap(),
        None => {
            let _ = std::fs::remove_file(&p);
        }
    }
    p
}

fn r(id: &str, ok: bool) -> (String, bool) {
    (id.to_string(), ok)
}

#[test]
fn passes_with_no_file() {
    ratchet("s", &[r("a", true)], &tmp("nofile", None));
}

#[test]
fn passes_when_listed_failure_fails() {
    let p = tmp("ok", Some("[s]\n\"a\" = { reason = \"because\" }\n"));
    ratchet("s", &[r("a", false), r("b", true)], &p);
}

#[test]
#[should_panic(expected = "not in known failures")]
fn unlisted_failure_panics() {
    ratchet("s", &[r("a", false)], &tmp("unlisted", None));
}

#[test]
#[should_panic(expected = "remove a")]
fn listed_but_passing_panics() {
    let p = tmp("passing", Some("[s]\n\"a\" = { reason = \"x\" }\n"));
    ratchet("s", &[r("a", true)], &p);
}

#[test]
#[should_panic(expected = "has no reason")]
fn entry_without_reason_panics() {
    let p = tmp("noreason", Some("[s]\n\"a\" = {}\n"));
    ratchet("s", &[r("a", false)], &p);
}

#[test]
fn other_section_is_ignored() {
    let p = tmp("othersec", Some("[t]\n\"a\" = { reason = \"x\" }\n"));
    ratchet("s", &[r("a", true)], &p);
}

#[test]
fn ignore_spaces_semantics() {
    assert!(ignore_spaces("a(b)", "a ( b )"));
    assert!(ignore_spaces("x+y", "x + y"));
    // '+-/' is a range: ',' and '.' are included
    assert!(ignore_spaces("a,b", "a , b"));
    assert!(ignore_spaces("a.b", "a . b"));
    // not trimmed, case-sensitive, other chars untouched
    assert!(!ignore_spaces("a", "A"));
    assert!(!ignore_spaces("a=b", "a = b"));
}

fn g(id: &str, dialect: &str, ok: bool) -> (String, String, bool) {
    (id.to_string(), dialect.to_string(), ok)
}

#[test]
#[should_panic(expected = "must start with one of")]
fn unprefixed_reason_panics() {
    let p = tmp(
        "unprefixed",
        Some("[s]\n\"a\" = { reason = \"because\" }\n"),
    );
    ratchet_gated("s", &[g("a", "d", false)], &p);
}

#[test]
fn only_upstream_counts_toward_the_gate() {
    let body = "[s]\n\
        \"a\" = { reason = \"upstream: x\" }\n\
        \"b\" = { reason = \"deliberate difference: x\" }\n\
        \"c\" = { reason = \"accepted difference: x\" }\n\
        \"d\" = { reason = \"invalid input: x\" }\n";
    let p = tmp("gate", Some(body));
    let mut results = vec![
        g("a", "d1", false),
        g("b", "d1", false),
        g("c", "d1", false),
        g("d", "d1", false),
    ];
    results.extend((0..16).map(|i| g(&format!("ok{i}"), "d1", true)));
    // 1 counted of 20 cases: exactly 5%.
    let counts = ratchet_gated("s", &results, &p);
    assert_eq!(counts, vec![("d1".to_string(), 1, 20)]);
}

#[test]
#[should_panic(expected = "gate")]
fn gate_over_five_percent_panics() {
    let p = tmp(
        "gateover",
        Some("[s]\n\"a\" = { reason = \"upstream: x\" }\n"),
    );
    let mut results = vec![g("a", "d1", false)];
    results.extend((0..18).map(|i| g(&format!("ok{i}"), "d1", true)));
    ratchet_gated("s", &results, &p);
}
