//! The HANA statement corpus captured from D2E's query-gen-svc (fixtures/hana/corpus.jsonl):
//! every statement parses with polyglot's HANA dialect, the number that translates does not drop,
//! and the corpus gate (Task 6: known_unsupported.toml ratchet, translation snapshots) holds.
mod common;
use common::hana_corpus::{error_class, hana_accepts, load, options, translate_row, Row};
use sqlrender_core::{translate_from, TargetDialect, TranslateError};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

#[test]
fn corpus_is_well_formed() {
    let rows = load();
    assert!(rows.len() >= 150, "corpus has {} statements", rows.len());
    let mut ids = std::collections::HashSet::new();
    for r in &rows {
        assert!(ids.insert(r.id.clone()), "duplicate id {}", r.id);
        assert!(
            !r.source.is_empty() && !r.sql.trim().is_empty(),
            "{}: empty field",
            r.id
        );
        let marks = r.sql.matches('?').count();
        assert!(
            r.params.len() <= marks,
            "{}: {} param types for {} markers",
            r.id,
            r.params.len(),
            marks
        );
        assert!(
            !r.legacy_postgresql.is_empty() && !r.legacy_duckdb.is_empty(),
            "{}",
            r.id
        );
    }
}

/// Read through `translate_from`, so placeholders and parameters are protected as the
/// translator does it. A construct without a translation yet is not a parse failure.
#[test]
fn corpus_parses_as_hana() {
    let rows = load();
    let mut failed = Vec::new();
    for r in &rows {
        let got = translate_from(&r.sql, "hana", "duckdb", &options(&r.params));
        if let Err(e @ TranslateError::Parse { .. }) = got {
            failed.push(format!("{} [{}]: {e}", r.id, r.source));
        }
    }
    assert!(
        failed.is_empty(),
        "{} of {} statements do not parse as HANA:\n{}",
        failed.len(),
        rows.len(),
        failed.join("\n")
    );
}

/// Statements HANA runs that translate to both PostgreSQL and DuckDB. Raise it when a construct
/// gains a mapping; the failure message lists the first error of every statement that does not.
const HANA_OK_TRANSLATED: usize = 726;

#[test]
fn corpus_translation_count() {
    let rows = load();
    let (mut translated, mut hana_ok, mut hana_ok_translated) = (0, 0, 0);
    let mut by_error = std::collections::BTreeMap::<String, Vec<String>>::new();
    for r in &rows {
        let ok = hana_accepts(&r.id);
        hana_ok += usize::from(ok);
        let options = options(&r.params)
            .with_upsert_key("ConfigDbModels_UserDefaultConfig", ["User", "ConfigType"]);
        let errors: Vec<String> = ["postgresql", "duckdb"]
            .into_iter()
            .filter_map(|target| {
                let e = translate_from(&r.sql, "hana", target, &options).err()?;
                Some(format!("{target}: {}", error_class(&e.to_string())))
            })
            .collect();
        if errors.is_empty() {
            translated += 1;
            hana_ok_translated += usize::from(ok);
        } else {
            let id = if ok {
                r.id.clone()
            } else {
                format!("{}(HANA error)", r.id)
            };
            by_error.entry(errors.join(" | ")).or_default().push(id);
        }
    }
    let mut breakdown: Vec<_> = by_error.into_iter().collect();
    breakdown.sort_by_key(|(_, ids)| std::cmp::Reverse(ids.len()));
    assert_eq!(
        hana_ok_translated,
        HANA_OK_TRANSLATED,
        "{hana_ok_translated} of the {hana_ok} statements HANA runs translate to both targets \
         ({translated} of all {}); first error per statement:\n{}",
        rows.len(),
        breakdown
            .iter()
            .map(|(e, ids)| format!("{:5}  {e}\n       {}", ids.len(), ids.join(" ")))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// Targets whose translations are snapshotted in `fixtures/hana/snapshots/<target>.txt`.
const SNAPSHOT_TARGETS: &[&str] = &[
    "postgresql",
    "duckdb",
    "snowflake",
    "bigquery",
    "sql server",
    "oracle",
    "spark",
];

/// Per target, each statement HANA runs (corpus order) with its translation or the construct
/// that stops it.
type Outcomes = BTreeMap<&'static str, Vec<(String, Result<String, String>)>>;

fn outcomes() -> &'static Outcomes {
    static OUTCOMES: OnceLock<Outcomes> = OnceLock::new();
    OUTCOMES.get_or_init(|| {
        let rows: Vec<Row> = load().into_iter().filter(|r| hana_accepts(&r.id)).collect();
        // One thread per target: the targets are independent.
        std::thread::scope(|scope| {
            let handles: Vec<_> = TargetDialect::all()
                .iter()
                .map(|target| {
                    let rows = &rows;
                    let name = target.name();
                    scope.spawn(move || {
                        let out: Vec<_> = rows
                            .iter()
                            .map(|r| (r.id.clone(), translate_row(r, name)))
                            .collect();
                        (name, out)
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        })
    })
}

/// Where a failing gate writes the file it would accept (`known_unsupported.toml`, the
/// snapshots), for review: `HANA_GATE_OUT`, if set.
fn gate_out(name: &str, text: &str) {
    if let Some(dir) = std::env::var_os("HANA_GATE_OUT") {
        let path = std::path::Path::new(&dir).join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap_or_else(|e| panic!("write {path:?}: {e}"));
    }
}

/// A TOML key or string.
fn toml_str(s: &str) -> String {
    toml::Value::String(s.to_string()).to_string()
}

fn toml_key(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        s.to_string()
    } else {
        toml_str(s)
    }
}

fn toml_ids(ids: &[&str]) -> String {
    let lines: Vec<String> = ids
        .chunks(8)
        .map(|chunk| {
            let quoted: Vec<String> = chunk.iter().map(|id| toml_str(id)).collect();
            format!("  {},", quoted.join(", "))
        })
        .collect();
    format!("[\n{}\n]", lines.join("\n"))
}

const KNOWN_UNSUPPORTED_HEADER: &str = "\
# Corpus statements that do not translate, per target and construct (the construct named by the
# translator's Unsupported error). A ratchet: `corpus_translates` fails when a listed statement
# translates (remove it) or an unlisted one fails. Statements HANA itself rejects are not gated;
# they are listed in `hana_rejected` (the statements whose expected_rows status is error).
# Only postgresql, duckdb and trexdb have verified HANA mappings; the other targets reject
# every HANA-specific construct by design.
";

/// Step 1 of the corpus gate: every statement HANA runs translates to every target or is
/// listed in `fixtures/hana/known_unsupported.toml` under the construct that stops it.
#[test]
fn corpus_translates() {
    let path = common::hana_corpus::hana_dir().join("known_unsupported.toml");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let known: toml::Table = toml::from_str(&text).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let rows = load();
    let rejected: Vec<&str> = rows
        .iter()
        .filter(|r| !hana_accepts(&r.id))
        .map(|r| r.id.as_str())
        .collect();
    let listed_rejected: BTreeSet<&str> = known
        .get("hana_rejected")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
        .collect();
    let mut problems = Vec::new();
    if listed_rejected != rejected.iter().copied().collect::<BTreeSet<&str>>() {
        problems.push(format!(
            "hana_rejected must list exactly the {} statements HANA rejects",
            rejected.len()
        ));
    }
    let mut proposal = format!(
        "{KNOWN_UNSUPPORTED_HEADER}\nhana_rejected = {}\n",
        toml_ids(&rejected)
    );
    let mut summary = Vec::new();
    for (target, results) in outcomes() {
        let mut listed = BTreeMap::<&str, &str>::new();
        if let Some(table) = known.get(*target).and_then(|v| v.as_table()) {
            for (construct, ids) in table {
                for id in ids
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str())
                {
                    if listed.insert(id, construct.as_str()).is_some() {
                        problems.push(format!("[{target}] {id} is listed twice"));
                    }
                }
            }
        }
        let gated: BTreeSet<&str> = results.iter().map(|(id, _)| id.as_str()).collect();
        for id in listed.keys().filter(|id| !gated.contains(*id)) {
            problems.push(format!(
                "[{target}] {id} is not a statement HANA runs: remove it"
            ));
        }
        let mut by_construct = BTreeMap::<&str, Vec<&str>>::new();
        let mut translated = 0;
        for (id, out) in results {
            match (out, listed.get(id.as_str())) {
                (Ok(_), listed) => {
                    translated += 1;
                    if let Some(construct) = listed {
                        problems.push(format!(
                            "[{target}] {id} translates now: remove it from {construct:?}"
                        ));
                    }
                }
                (Err(construct), listed) => {
                    match listed {
                        Some(l) if *l == construct.as_str() => {}
                        Some(l) => problems.push(format!(
                            "[{target}] {id} fails with {construct:?}, listed under {l:?}"
                        )),
                        None => problems.push(format!(
                            "[{target}] {id} does not translate ({construct:?}) and is not listed"
                        )),
                    }
                    by_construct
                        .entry(construct.as_str())
                        .or_default()
                        .push(id.as_str());
                }
            }
        }
        summary.push(format!(
            "{target}: {translated} of {} translate",
            results.len()
        ));
        if !by_construct.is_empty() {
            proposal.push_str(&format!("\n[{}]\n", toml_key(target)));
            for (construct, ids) in &by_construct {
                proposal.push_str(&format!("{} = {}\n", toml_str(construct), toml_ids(ids)));
            }
        }
    }
    println!("{}", summary.join("\n"));
    if !problems.is_empty() {
        gate_out("known_unsupported.toml", &proposal);
    }
    let shown = problems.len().min(200);
    assert!(
        problems.is_empty(),
        "{} known_unsupported.toml violations (first {shown}):\n{}\n\n{}",
        problems.len(),
        problems[..shown].join("\n"),
        summary.join("\n")
    );
}

/// Step 2 of the corpus gate: the translation of every statement HANA runs, for each of
/// [`SNAPSHOT_TARGETS`] where it translates, compared with
/// `fixtures/hana/snapshots/<target>.txt`. After an intended output change, re-bless with
/// `SNAPSHOT_BLESS=1 cargo test --test hana_corpus corpus_snapshots` and review the diff.
#[test]
fn corpus_snapshots() {
    let dir = common::hana_corpus::hana_dir().join("snapshots");
    let bless = std::env::var_os("SNAPSHOT_BLESS").is_some();
    let mut changed = Vec::new();
    for target in SNAPSHOT_TARGETS {
        let mut text = String::new();
        for (id, out) in &outcomes()[target] {
            if let Ok(sql) = out {
                text.push_str(&format!("=== {id}\n{sql}\n"));
            }
        }
        let file = format!("{}.txt", target.replace(' ', "_"));
        let path = dir.join(&file);
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        if old == text {
            continue;
        }
        if bless {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&path, &text).unwrap();
            continue;
        }
        gate_out(&format!("snapshots/{file}"), &text);
        let entries = |t: &str| -> BTreeMap<String, String> {
            t.split("=== ")
                .filter(|e| !e.is_empty())
                .map(|e| {
                    let (id, sql) = e.split_once('\n').unwrap_or((e, ""));
                    (id.to_string(), sql.to_string())
                })
                .collect()
        };
        let (old, new) = (entries(&old), entries(&text));
        let ids: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
        let diffs: Vec<String> = ids
            .into_iter()
            .filter(|id| old.get(*id) != new.get(*id))
            .map(|id| {
                format!(
                    "=== {id}\n  snapshot: {}\n  now: {}",
                    old.get(id).map_or("(none)", |s| s.trim_end()),
                    new.get(id).map_or("(none)", |s| s.trim_end())
                )
            })
            .collect();
        let shown = diffs.len().min(20);
        changed.push(format!(
            "{}: {} statements differ (first {shown}):\n{}",
            path.display(),
            diffs.len(),
            diffs[..shown].join("\n")
        ));
    }
    assert!(
        changed.is_empty(),
        "HANA corpus translations differ from the snapshot (re-bless with SNAPSHOT_BLESS=1 if \
         intended):\n{}",
        changed.join("\n")
    );
}
