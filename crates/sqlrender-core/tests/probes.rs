//! The differential probes of `fixtures/probes` (format: `common::probe::format`).

mod common;

/// The probe format, and the migration of the DuckDB to HANA probes from
/// `fixtures/duckdb_to_hana` (`probes.jsonl`, `seed.sql`), checked against those files while
/// they exist.
mod format {
    use super::common::fixtures_dir;
    use super::common::probe::format::{
        expectations, fixture, pairs, parse_expectations, parse_pairs, parse_probe, probes,
        qualify, text_for, Emptiness, Expectations, PairConfig, ParamType, Topology,
    };
    use serde::Deserialize;
    use sqlrender_core::engine::{Engine, Mode};
    use sqlrender_core::DuckDbParamType;

    /// A probe of the old `fixtures/duckdb_to_hana/probes.jsonl`.
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct OldProbe {
        id: String,
        sql: String,
        expect: String,
        #[serde(default)]
        ordered: bool,
        #[serde(default)]
        ties: bool,
        #[serde(default)]
        declines: Option<String>,
        #[serde(default)]
        error: Option<String>,
        #[serde(default)]
        approx: bool,
        #[serde(default)]
        rows: Option<String>,
        #[serde(default)]
        note: Option<String>,
        #[serde(default)]
        params: Vec<OldParam>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct OldParam {
        #[serde(rename = "type")]
        param_type: String,
        value: serde_json::Value,
    }

    fn old(name: &str) -> String {
        let path = fixtures_dir().join("duckdb_to_hana").join(name);
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"))
    }

    fn old_probes() -> Vec<OldProbe> {
        old("probes.jsonl")
            .lines()
            .filter(|l| !l.trim().is_empty())
            .enumerate()
            .map(|(i, l)| {
                serde_json::from_str(l)
                    .unwrap_or_else(|e| panic!("old probes.jsonl line {}: {e}", i + 1))
            })
            .collect()
    }

    /// The probes that name no `h.probe.<table>`: their DuckDB text is kept as it was.
    const UNQUALIFIED: [&str; 3] = ["identifier-case-upper", "table-function", "other-catalog"];

    /// The DuckDB names under trex's topology: the `h` catalog, then the schema and the table.
    fn trex_names(schema: &str, table: &str) -> Vec<String> {
        vec!["h".to_string(), schema.to_string(), table.to_string()]
    }

    /// The sections of `exp` that list `id`, with their texts, as the old `expect` words.
    fn listed_as(exp: &Expectations, id: &str) -> Vec<(&'static str, Option<String>)> {
        let mut found = Vec::new();
        if let Some(d) = exp.unsupported.get(id) {
            found.push(("unsupported", Some(d.declines.clone())));
        }
        if let Some(e) = exp.target_error.get(id) {
            found.push(("hana-error", Some(e.error.clone())));
        }
        if exp.not_admitted.contains(id) {
            found.push(("not-admitted", None));
        }
        if let Some(r) = exp.skipped.get(id) {
            found.push(("skipped", Some(r.reason.clone())));
        }
        found
    }

    #[test]
    fn migrated_probes_are_the_old_ones() {
        let olds = old_probes();
        let news = probes();
        assert_eq!(olds.len(), 575, "the old probes");
        let old_ids: Vec<&str> = olds.iter().map(|p| p.id.as_str()).collect();
        let new_ids: Vec<&str> = news.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(new_ids, old_ids, "the same probes in the same order");
        let exp = expectations(Engine::DuckDb, Engine::Hana);
        let mut problems: Vec<String> = Vec::new();
        for (o, n) in olds.iter().zip(&news) {
            let id = &o.id;
            match text_for(n, Engine::DuckDb).and_then(|t| qualify(&t, Engine::DuckDb, &trex_names))
            {
                Ok(sql) if sql == o.sql => {}
                Ok(sql) => problems.push(format!("{id}: qualified to {sql:?}, was {:?}", o.sql)),
                Err(e) => problems.push(format!("{id}: {e}")),
            }
            if UNQUALIFIED.contains(&id.as_str()) {
                if n.sql_by.get("duckdb") != Some(&o.sql) || n.sql_by.len() != 1 {
                    problems.push(format!("{id}: `sql_by` is not the old DuckDB text alone"));
                }
            } else if !n.sql_by.is_empty() {
                problems.push(format!("{id}: an `sql_by` the old probe did not need"));
            }
            if n.dialect != "duckdb" || n.sql.contains("h.probe.") || n.sql.contains("H.PROBE.") {
                problems.push(format!("{id}: not neutral DuckDB SQL over probe.<table>"));
            }
            let old_types: Vec<&str> = o.params.iter().map(|p| p.param_type.as_str()).collect();
            let new_types: Vec<&str> = n
                .params
                .iter()
                .map(|p| p.param_type.duckdb_name())
                .collect();
            if new_types != old_types {
                problems.push(format!(
                    "{id}: parameter types {new_types:?}, were {old_types:?}"
                ));
            }
            for (a, b) in o.params.iter().zip(&n.params) {
                if a.value != b.value {
                    // Types only: a value never shows.
                    problems.push(format!(
                        "{id}: a {} parameter's value differs",
                        a.param_type
                    ));
                }
                if b.param_type.duckdb_type() != DuckDbParamType::from_duckdb(&a.param_type) {
                    problems.push(format!("{id}: a {} parameter's DuckDB type", a.param_type));
                }
            }
            let rows = match o.rows.as_deref() {
                None | Some("nonempty") => Emptiness::Nonempty,
                Some("empty") => Emptiness::Empty,
                Some(other) => panic!("{id}: old rows {other:?}"),
            };
            if (n.ordered, n.ties, n.approx, n.rows, &n.note)
                != (o.ordered, o.ties, o.approx, rows, &o.note)
            {
                problems.push(format!(
                    "{id}: `ordered`, `ties`, `approx`, `rows` or `note` differ"
                ));
            }
            let want: Vec<(&str, Option<String>)> = match o.expect.as_str() {
                "agrees" => Vec::new(),
                "unsupported" => vec![("unsupported", o.declines.clone())],
                "hana-error" => vec![("hana-error", o.error.clone())],
                "not-admitted" => vec![("not-admitted", None)],
                other => panic!("{id}: old expect {other:?}"),
            };
            let got = listed_as(&exp, id);
            if got != want {
                problems.push(format!(
                    "{id}: expected as {got:?}, was {:?} {:?} {:?}",
                    o.expect, o.declines, o.error
                ));
            }
        }
        let not_agreeing = olds.iter().filter(|o| o.expect != "agrees").count();
        assert_eq!(
            exp.listed().len(),
            not_agreeing,
            "expect/duckdb-hana.toml lists the old probes that do not agree, and no others"
        );
        assert!(
            problems.is_empty(),
            "{} migration problems:\n{}",
            problems.len(),
            problems.join("\n")
        );
    }

    #[test]
    fn neutral_types_name_the_old_ones() {
        let old: Vec<&str> = ParamType::ALL.iter().map(|t| t.duckdb_name()).collect();
        assert_eq!(
            old,
            ["VARCHAR", "TINYINT", "SMALLINT", "INTEGER", "BIGINT", "HUGEINT", "DOUBLE"]
        );
        let neutral: Vec<&str> = ParamType::ALL.iter().map(|t| t.name()).collect();
        assert_eq!(
            neutral,
            ["varchar", "int8", "int16", "int32", "int64", "int128", "float64"]
        );
        assert_eq!(ParamType::Int128.duckdb_type(), DuckDbParamType::Other);
        assert_eq!(ParamType::Float64.duckdb_type(), DuckDbParamType::Other);
        assert_eq!(ParamType::Int8.duckdb_type(), DuckDbParamType::TinyInt);
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let p = parse_probe(r#"{"id": "x", "sql": "SELECT 1 FROM probe.nums"}"#).unwrap();
        assert_eq!(p.dialect, "duckdb");
        assert_eq!(p.rows, Emptiness::Nonempty);
        assert!(p.params.is_empty() && p.sql_by.is_empty() && !p.ordered);

        for (line, unknown) in [
            (
                r#"{"id": "x", "sql": "SELECT 1", "expect": "agrees"}"#,
                "unknown field `expect`",
            ),
            (
                r#"{"id": "x", "sql": "SELECT 1", "declines": "y"}"#,
                "unknown field `declines`",
            ),
            (
                r#"{"id": "x", "sql": "SELECT 1", "error": "y"}"#,
                "unknown field `error`",
            ),
            (
                r#"{"id": "x", "sql": "S", "params": [{"type": "int32", "value": 1, "name": "a"}]}"#,
                "unknown field `name`",
            ),
            (
                r#"{"id": "x", "sql": "SELECT 1", "params": [{"type": "INTEGER", "value": 1}]}"#,
                "unknown variant `INTEGER`",
            ),
            (
                r#"{"id": "x", "sql": "SELECT 1", "rows": "some"}"#,
                "unknown variant `some`",
            ),
            (
                r#"{"id": "x", "sql": "SELECT 1", "dialect": "sql server"}"#,
                "unknown engine",
            ),
            (
                r#"{"id": "x", "sql": "SELECT 1", "sql_by": {"mysql": "SELECT 1"}}"#,
                "unknown engine",
            ),
        ] {
            let e = parse_probe(line).unwrap_err();
            assert!(e.contains(unknown), "{line}: {e}");
        }
        // A value that is not of its type is named by the type only.
        let e = parse_probe(
            r#"{"id": "x", "sql": "SELECT $1", "params": [{"type": "int8", "value": "sekret"}]}"#,
        )
        .unwrap_err();
        assert!(e.contains("int8") && !e.contains("sekret"), "{e}");

        let pair =
            "[[pair]]\nfrom = \"duckdb\"\nto = \"hana\"\nmode = \"exact\"\ntopology = \"native\"\n";
        assert_eq!(parse_pairs(pair).unwrap().len(), 1);
        for (text, unknown) in [
            (format!("{pair}extra = 1\n"), "unknown field `extra`"),
            (format!("{pair}[skip]\n"), "unknown field `skip`"),
            (pair.replace("\"hana\"", "\"sql server\""), "unknown engine"),
            (pair.replace("\"exact\"", "\"strict\""), "unknown mode"),
            (
                pair.replace("\"native\"", "\"trex\""),
                "unknown variant `trex`",
            ),
        ] {
            let e = parse_pairs(&text).unwrap_err();
            assert!(e.contains(unknown), "{text}: {e}");
        }

        let exp = "[unsupported]\na = { declines = \"x\" }\n[not-admitted]\nids = [\"b\"]\n";
        let parsed = parse_expectations(exp).unwrap();
        assert_eq!(
            parsed.listed(),
            [("a", "unsupported"), ("b", "not-admitted")]
        );
        for (text, unknown) in [
            (
                "[unsupported]\na = { declines = \"x\", why = \"y\" }\n",
                "unknown field `why`",
            ),
            ("[fails]\na = { reason = \"x\" }\n", "unknown field `fails`"),
            (
                "[not-admitted]\nids = []\nmore = 1\n",
                "unknown field `more`",
            ),
            (
                "[skipped]\na = { because = \"x\" }\n",
                "unknown field `because`",
            ),
            (
                "[unsupported]\na = { declines = \"x\" }\n[skipped]\na = { reason = \"y\" }\n",
                "listed in",
            ),
            ("[unsupported]\na = { declines = \" \" }\n", "empty"),
        ] {
            let e = parse_expectations(text).unwrap_err();
            assert!(e.contains(unknown), "{text}: {e}");
        }
    }

    #[test]
    fn pairs_hold_the_old_duckdb_to_hana_setup() {
        assert_eq!(
            pairs(),
            [PairConfig {
                from: Engine::DuckDb,
                to: Engine::Hana,
                mode: Mode::Exact,
                topology: Topology::TrexHanaScan,
                catalog_alias: Some("h".to_string()),
            }]
        );
        assert_eq!(pairs()[0].name(), "duckdb>hana");
    }

    #[test]
    fn qualify_names_tables_for_each_executor() {
        let sql = "SELECT a.id FROM probe.nums AS a JOIN probe.\"Mixed\" AS m ON a.id = m.\"Id\" \
                   WHERE a.s = 'probe.nums' AND EXISTS (SELECT 1 FROM probe.texts)";
        let duck = qualify(sql, Engine::DuckDb, &trex_names).unwrap();
        assert_eq!(
            duck,
            "SELECT a.id FROM h.probe.nums AS a JOIN h.probe.\"Mixed\" AS m ON a.id = m.\"Id\" \
             WHERE a.s = 'probe.nums' AND EXISTS (SELECT 1 FROM h.probe.texts)"
        );
        let hana = qualify(sql, Engine::Hana, &|s: &str, t: &str| {
            let upper = |n: &str| {
                if n == "Mixed" {
                    n.to_string()
                } else {
                    n.to_ascii_uppercase()
                }
            };
            vec![upper(s), upper(t)]
        })
        .unwrap();
        assert_eq!(
            hana,
            "SELECT a.id FROM PROBE.NUMS AS a JOIN PROBE.\"Mixed\" AS m ON a.id = m.\"Id\" \
             WHERE a.s = 'probe.nums' AND EXISTS (SELECT 1 FROM PROBE.TEXTS)"
        );
        // A table with a catalog, and a table function, are left alone.
        for other in [
            "SELECT * FROM h.probe.nums",
            "SELECT * FROM memory.main.x",
            "SELECT * FROM read_csv('x.csv')",
        ] {
            assert_eq!(qualify(other, Engine::DuckDb, &trex_names).unwrap(), other);
        }
        // Text before a reference that is not ASCII: spans count characters, not bytes.
        assert_eq!(
            qualify(
                "SELECT 'Äpfel', (SELECT max(id) FROM probe.nums)",
                Engine::DuckDb,
                &trex_names
            )
            .unwrap(),
            "SELECT 'Äpfel', (SELECT max(id) FROM h.probe.nums)"
        );
    }

    /// Lines of the DuckDB seed before the respelled HANA seed.
    const DUCKDB_SEED_HEADER: &str = "-- DuckDB's spelling of hana.sql, generated by \
        `duckdb_spelling` (tests/probes.rs); regenerate with\n-- SNAPSHOT_BLESS=1 cargo test -p \
        sqlrender-core --test probes format. Do not edit.\n";

    /// HANA's types of the seed as DuckDB's nearest: whole words outside quotes, in `CREATE`
    /// statements only (`CREATE COLUMN TABLE` as `CREATE TABLE`, `TINYINT` (0 to 255) as
    /// `UTINYINT`, `SECONDDATE` as `TIMESTAMP_S`, `SMALLDECIMAL` as `DECIMAL(16,6)`). The same as
    /// `exec_duckdb_to_hana.rs`'s, which Task 8.2 moves to `common/probe/exec_duckdb.rs`.
    fn duckdb_spelling(statement: &str) -> String {
        if !statement
            .trim_start()
            .to_ascii_uppercase()
            .starts_with("CREATE")
        {
            return statement.to_string();
        }
        let statement = statement.replacen("CREATE COLUMN TABLE", "CREATE TABLE", 1);
        let mut out = String::with_capacity(statement.len());
        let mut word = String::new();
        let mut quoted = false;
        let flush = |word: &mut String, out: &mut String| {
            out.push_str(match word.as_str() {
                "TINYINT" => "UTINYINT",
                "SECONDDATE" => "TIMESTAMP_S",
                "SMALLDECIMAL" => "DECIMAL(16,6)",
                w => w,
            });
            word.clear();
        };
        for c in statement.chars() {
            if !quoted && (c.is_ascii_alphanumeric() || c == '_') {
                word.push(c);
                continue;
            }
            flush(&mut word, &mut out);
            if c == '"' || c == '\'' {
                quoted = !quoted;
            }
            out.push(c);
        }
        flush(&mut word, &mut out);
        out
    }

    /// `seed/duckdb.sql` from `seed/hana.sql`: each `CREATE` statement (one line each) respelled
    /// by [`duckdb_spelling`], every other line as it is.
    fn duckdb_seed(hana: &str) -> String {
        let mut out = String::from(DUCKDB_SEED_HEADER);
        for line in hana.lines() {
            let code = line.trim_start();
            if !code.starts_with("--") && code.to_ascii_uppercase().starts_with("CREATE") {
                assert!(
                    line.ends_with(';'),
                    "a CREATE statement on more than one line: {line}"
                );
                out.push_str(&duckdb_spelling(line));
            } else {
                out.push_str(line);
            }
            out.push('\n');
        }
        out
    }

    /// A seed's statements: `--` comment lines dropped, split at `;`.
    fn statements(text: &str) -> Vec<String> {
        let code: String = text
            .lines()
            .filter(|l| !l.trim_start().starts_with("--"))
            .collect::<Vec<_>>()
            .join("\n");
        code.split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    }

    fn read(path: &std::path::Path) -> String {
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path:?}: {e}"))
    }

    #[test]
    fn hana_seed_is_the_old_seed() {
        assert!(
            read(&fixture("seed/hana.sql")) == old("seed.sql"),
            "fixtures/probes/seed/hana.sql differs from fixtures/duckdb_to_hana/seed.sql"
        );
    }

    #[test]
    fn duckdb_seed_is_the_hana_seed_respelled() {
        let hana = read(&fixture("seed/hana.sql"));
        let want = duckdb_seed(&hana);
        let path = fixture("seed/duckdb.sql");
        if std::env::var_os("SNAPSHOT_BLESS").is_some() {
            std::fs::write(&path, &want).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        } else {
            let have = std::fs::read_to_string(&path).unwrap_or_default();
            assert!(
                have == want,
                "fixtures/probes/seed/duckdb.sql is not seed/hana.sql respelled (re-bless with \
                 SNAPSHOT_BLESS=1 cargo test -p sqlrender-core --test probes format)"
            );
        }
        let respelled: Vec<String> = statements(&hana)
            .iter()
            .map(String::as_str)
            .map(duckdb_spelling)
            .collect();
        assert_eq!(statements(&want), respelled);
    }
}
