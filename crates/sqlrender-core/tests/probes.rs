//! The differential probes of `fixtures/probes` (format: `common::probe::format`).

mod common;

/// The probe format, and the migration of the DuckDB to HANA probes from
/// `fixtures/duckdb_to_hana` (`probes.jsonl`, `seed.sql`), checked against those files while
/// they exist.
mod format {
    use super::common::fixtures_dir;
    use super::common::probe::exec_duckdb::duckdb_spelling;
    use super::common::probe::format::{
        expectations, fixture, pairs, parse_expectations, parse_pairs, parse_probe,
        parse_skip_tables, probes, qualify, skip_tables, text_for, Emptiness, Expectations,
        PairConfig, ParamType, Topology,
    };
    use super::common::probe::{seed_for, seed_statements};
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

    /// `seed_for` reads each seed as the old loader did: `--` comment lines dropped, split at
    /// `;` (here: at a `;` ending a line, which every statement of both seeds does).
    #[test]
    fn seed_for_splits_as_the_old_loader() {
        for engine in [Engine::DuckDb, Engine::Hana] {
            let text = read(&fixture(&format!("seed/{}.sql", engine.slug())));
            assert_eq!(seed_for(engine), statements(&text), "{}", engine.slug());
        }
        // A newline inside a string literal stays in its statement.
        assert_eq!(
            seed_statements(
                "-- c\nINSERT INTO t VALUES (1, 'x\ny');\nINSERT INTO t VALUES (2, 'z');"
            ),
            [
                "INSERT INTO t VALUES (1, 'x\ny')",
                "INSERT INTO t VALUES (2, 'z')"
            ]
        );
    }

    #[test]
    fn skip_tables_name_engines_and_tables() {
        // The fixture parses; each engine it names is a slug.
        let _ = skip_tables();
        let pair =
            "[[pair]]\nfrom = \"duckdb\"\nto = \"hana\"\nmode = \"exact\"\ntopology = \"native\"\n";
        let text = format!("{pair}[skip_tables]\npostgresql = [\"types\", \"cm_row\"]\n");
        assert_eq!(parse_pairs(&text).unwrap().len(), 1);
        let skips = parse_skip_tables(&text).unwrap();
        assert_eq!(skips.len(), 1);
        let tables: Vec<&str> = skips["postgresql"].iter().map(String::as_str).collect();
        assert_eq!(tables, ["cm_row", "types"]);
        assert!(parse_skip_tables(pair).unwrap().is_empty());
        for (text, wrong) in [
            (
                format!("{pair}[skip_tables]\n\"sql server\" = [\"types\"]\n"),
                "unknown engine",
            ),
            (
                format!("{pair}[skip_tables]\npostgresql = [\"types\", \"types\"]\n"),
                "listed twice",
            ),
            (
                format!("{pair}[skip_tables]\npostgresql = [\" \"]\n"),
                "empty table name",
            ),
            (
                format!("{pair}[skip_tables]\npostgresql = \"types\"\n"),
                "invalid type",
            ),
        ] {
            let e = parse_skip_tables(&text).unwrap_err();
            assert!(e.contains(wrong), "{text}: {e}");
        }
    }
}

/// The executors and the seeds: every engine holds the same seeded rows.
mod seeds {
    use super::common::probe::cells::{conform_rows, kinds, trex_value, Cell};
    use super::common::probe::exec_duckdb::{DuckDb, TREX_ALIAS};
    use super::common::probe::format::{pairs, qualify, skip_tables, Topology, SCHEMA};
    use super::common::probe::{
        connect, neutral_identifier, probe_engines, seed_for, Executor, Rows,
    };
    use sqlrender_core::engine::Engine;
    use std::collections::BTreeMap;
    use std::fmt::Write as _;

    /// `SELECT * FROM probe.<table> ORDER BY 1`, named as `ex` names the table.
    fn read_table(ex: &mut dyn Executor, table: &str) -> Result<Rows, String> {
        let sql = format!(
            "SELECT * FROM {SCHEMA}.{} ORDER BY 1",
            neutral_identifier(table)
        );
        let sql = qualify(&sql, ex.engine(), &|s: &str, t: &str| ex.names(s, t))?;
        ex.query(&sql, &[])
    }

    /// Rows as trex's hana scan delivers them, by each column's type ([`trex_value`]).
    fn trex_rows(rows: &Rows) -> Rows {
        let types: Vec<&str> = rows.columns.iter().map(|(_, t)| t.as_str()).collect();
        Rows {
            columns: rows.columns.clone(),
            rows: rows
                .rows
                .iter()
                .map(|row| {
                    row.iter()
                        .zip(&types)
                        .map(|(c, t)| trex_value(c, t))
                        .collect()
                })
                .collect(),
        }
    }

    /// Whether `other` holds `reference`'s rows (as a multiset, each value put into the kind of
    /// its column on the reference side, floats bit for bit) under the same column names
    /// (ignoring case).
    fn same_rows(reference: &Rows, other: &Rows) -> Result<(), String> {
        let names = |r: &Rows| -> Vec<String> {
            r.columns
                .iter()
                .map(|(n, _)| n.to_ascii_lowercase())
                .collect()
        };
        if names(reference) != names(other) {
            return Err(format!(
                "columns {:?}, the reference's {:?}",
                names(other),
                names(reference)
            ));
        }
        let kinds = kinds(reference.columns.len(), &reference.rows);
        let want = conform_rows(&reference.rows, &kinds, false, false);
        let have = conform_rows(&other.rows, &kinds, false, false);
        if want == have {
            return Ok(());
        }
        let row = |r: Option<&Vec<Cell>>| match r {
            Some(r) => {
                let cells: Vec<String> = r.iter().map(Cell::to_string).collect();
                format!("({})", cells.join(", "))
            }
            None => "(no row)".to_string(),
        };
        let mut out = format!(
            "{} rows, the reference {}; differing rows (reference | this):\n",
            have.len(),
            want.len()
        );
        let mut shown = 0;
        for i in 0..want.len().max(have.len()) {
            let (w, h) = (want.get(i), have.get(i));
            if w != h {
                if shown == 12 {
                    out.push_str("      …\n");
                    break;
                }
                let _ = writeln!(out, "      {} | {}", row(w), row(h));
                shown += 1;
            }
        }
        Err(out)
    }

    /// The topology DuckDB reads `engine`'s tables in: that of the pair `duckdb>engine`, else
    /// native.
    fn topology(engine: Engine) -> Topology {
        match pairs()
            .into_iter()
            .find(|p| p.from == Engine::DuckDb && p.to == engine)
        {
            Some(p) => {
                if p.topology == Topology::TrexHanaScan {
                    assert_eq!(
                        p.catalog_alias.as_deref(),
                        Some(TREX_ALIAS),
                        "pair {}: the DuckDB executor attaches trex's view as {TREX_ALIAS}",
                        p.name()
                    );
                }
                p.topology
            }
            None => Topology::Native,
        }
    }

    /// Before any probe runs: each table of DuckDB's seed holds the same rows on every engine
    /// that connects (`PROBE_ENGINES`), read as DuckDB reads that engine's tables (trex's view for
    /// a `trex-hana-scan` pair). Without another engine it checks DuckDB under trex's topology
    /// against DuckDB's own tables taken through trex's scan ([`trex_value`]), which tests the
    /// view's SQL ([`super::common::probe::exec_duckdb::trex_column`]) against that model. A
    /// table an engine lacks is `skipped-table <engine> <table>`, allowed only if `pairs.toml`
    /// lists it under `[skip_tables]`.
    #[test]
    fn seeds_hold_the_same_rows() {
        let seed = seed_for(Engine::DuckDb);
        let mut native = DuckDb::open().unwrap();
        native.seed(&seed).unwrap_or_else(|e| panic!("{e}"));
        let mut trex = DuckDb::open().unwrap();
        trex.seed(&seed).unwrap_or_else(|e| panic!("{e}"));
        trex.source_view(Topology::TrexHanaScan, &native)
            .unwrap_or_else(|e| panic!("{e}"));
        let tables: Vec<String> = native.catalog(SCHEMA).into_iter().map(|t| t.name).collect();
        assert!(tables.len() >= 10, "DuckDB's seed: tables {tables:?}");
        let trex_tables: Vec<String> = trex.catalog(SCHEMA).into_iter().map(|t| t.name).collect();
        assert_eq!(trex_tables, tables, "trex's view holds every seeded table");

        let mut problems: Vec<String> = Vec::new();
        let mut references: BTreeMap<&str, (Rows, Rows)> = BTreeMap::new();
        for t in &tables {
            let read =
                |ex: &mut DuckDb| read_table(ex, t).unwrap_or_else(|e| panic!("DuckDB {t}: {e}"));
            let (own, viewed) = (read(&mut native), read(&mut trex));
            if let Err(e) = same_rows(&viewed, &trex_rows(&own)) {
                problems.push(format!("duckdb under trex-hana-scan, {t}: {e}"));
            }
            references.insert(t.as_str(), (own, viewed));
        }
        let mut checked = vec![format!(
            "duckdb under trex-hana-scan ({} tables)",
            tables.len()
        )];

        let skips = skip_tables();
        let tables_of = |slug: &str| -> Vec<&str> {
            skips
                .get(slug)
                .map(|s| s.iter().map(String::as_str).collect())
                .unwrap_or_default()
        };
        for (slug, listed) in &skips {
            for t in listed {
                if !tables.contains(t) {
                    problems.push(format!(
                        "[skip_tables] {slug}: {t} is not a table of DuckDB's seed"
                    ));
                }
            }
        }
        for engine in probe_engines() {
            if engine == Engine::DuckDb {
                continue;
            }
            let Some(mut ex) = connect(engine) else {
                continue;
            };
            let slug = engine.slug();
            let topology = topology(engine);
            ex.seed(&seed_for(engine))
                .unwrap_or_else(|e| panic!("{slug}: {e}"));
            let probe_names = ex.names(SCHEMA, "t");
            let schema = &probe_names[probe_names.len() - 2];
            let present: Vec<String> = ex.catalog(schema).into_iter().map(|t| t.name).collect();
            let skipped = tables_of(slug);
            let mut compared = 0;
            for t in &tables {
                let names = ex.names(SCHEMA, t);
                let name = names.last().expect("a table name");
                match (present.contains(name), skipped.contains(&t.as_str())) {
                    (false, true) => println!("skipped-table {slug} {t}"),
                    (false, false) => problems.push(format!(
                        "{slug}: table {t} is not seeded (list it under [skip_tables] {slug} in \
                         pairs.toml if its seed leaves it out)"
                    )),
                    (true, true) => problems.push(format!(
                        "{slug}: remove {t} from [skip_tables]: it is seeded"
                    )),
                    (true, false) => {
                        let (own, viewed) = &references[t.as_str()];
                        let result = read_table(ex.as_mut(), t).and_then(|rows| match topology {
                            Topology::TrexHanaScan => same_rows(viewed, &trex_rows(&rows)),
                            Topology::Native => same_rows(own, &rows),
                        });
                        if let Err(e) = result {
                            problems.push(format!("{slug}, {t}: {e}"));
                        }
                        compared += 1;
                    }
                }
            }
            checked.push(format!("{slug} ({compared} tables)"));
        }
        println!("seeds: {}", checked.join(", "));
        assert!(
            problems.is_empty(),
            "{} seed differences:\n{}",
            problems.len(),
            problems.join("\n")
        );
    }
}

/// The value forms of `common::probe::cells` and the engines' types.
mod cells {
    use super::common::probe::cells::{
        approx, conform, exact, hana_timestamp, normalize_hana_timestamp, time_of_day, timestamp,
        trex_value, withheld, Cell, Kind,
    };
    use super::common::probe::exec_duckdb::duckdb_spelling;
    use super::common::probe::exec_hana::cast_removes;
    use super::common::probe::format::ParamType;
    use super::common::probe::Bound;

    #[test]
    fn normal_forms() {
        assert_eq!(
            normalize_hana_timestamp("2024-01-15T12:34:56.7890000"),
            "2024-01-15 12:34:56.789"
        );
        assert_eq!(
            normalize_hana_timestamp("2024-01-15T12:34:56.0000000"),
            "2024-01-15 12:34:56"
        );
        assert_eq!(normalize_hana_timestamp("2024-01-15"), "2024-01-15");
        assert!(cast_removes("INT", "HUGEINT"));
        assert!(cast_removes("FIXED8", "DOUBLE"));
        assert!(cast_removes("DAYDATE", "VARCHAR"));
        assert!(cast_removes("DAYDATE", "DATE"));
        assert!(!cast_removes("DOUBLE", "BIGINT"));
        assert!(cast_removes("INT", "SMALLINT"));
        assert!(cast_removes("TINYINT", "SMALLINT"));
        assert!(!cast_removes("REAL", "INTEGER"));
        assert!(!cast_removes("NVARCHAR", "DATE"));
        assert_eq!(
            duckdb_spelling(
                "CREATE COLUMN TABLE t (a TINYINT, b SECONDDATE, c SMALLDECIMAL, \"TINYINT\" INTEGER)"
            ),
            "CREATE TABLE t (a UTINYINT, b TIMESTAMP_S, c DECIMAL(16,6), \"TINYINT\" INTEGER)"
        );
        assert_eq!(
            duckdb_spelling("INSERT INTO t VALUES ('TINYINT')"),
            "INSERT INTO t VALUES ('TINYINT')"
        );
        assert_eq!(exact("1.50"), "1.5");
        assert_eq!(exact("-0.00"), "0");
        assert_eq!(exact("007"), "7");
        assert_eq!(exact("-2.250"), "-2.25");
        assert_eq!(exact("10"), "10");
        assert_eq!(approx(0.1), approx(0.1000000000000001));
        assert_eq!(approx(-0.0), "0");
        assert_eq!(timestamp(0), "1970-01-01 00:00:00.000000");
        assert_eq!(timestamp(-1), "1969-12-31 23:59:59.999999");
        assert_eq!(time_of_day(0), "00:00:00");
        assert_eq!(time_of_day(37_801_500_000), "10:30:01.500000");
        assert_eq!(
            hana_timestamp("2020-02-29T23:59:59.9999990"),
            "2020-02-29 23:59:59.999999"
        );
        assert_eq!(
            hana_timestamp("2020-02-29T23:59:59.9999991"),
            "2020-02-29 23:59:59.9999991"
        );
        assert_eq!(
            hana_timestamp("2020-01-01T10:30:00"),
            "2020-01-01 10:30:00.000000"
        );
    }

    fn s(v: &str) -> String {
        v.to_string()
    }

    /// `trex_value` then `conform` give what the old runner's `hana_cell(trex_value(v))` gave.
    #[test]
    fn conform_puts_values_into_the_reference_kind() {
        let k = Some;
        // Integers and decimals, as exact numbers or floats.
        assert_eq!(
            conform(&Cell::Exact(s("1.50")), k(Kind::Exact), false),
            Cell::Exact(s("1.5"))
        );
        assert_eq!(
            conform(&Cell::Exact(s("7")), k(Kind::Approx), false),
            Cell::Approx(s("7.0"))
        );
        assert_eq!(
            conform(&Cell::Approx(s("2.5")), k(Kind::Exact), false),
            Cell::Exact(s("2.5"))
        );
        assert_eq!(
            conform(&Cell::Approx(s("0.1")), k(Kind::Approx), true),
            Cell::Approx(approx(0.1))
        );
        assert_eq!(
            conform(&Cell::Approx(s("-0.0")), k(Kind::Approx), false),
            Cell::Approx(s("-0.0"))
        );
        // A HANA DECIMAL under trex's scan: hdbconnect's f64.
        let d = trex_value(
            &Cell::Exact(s("9007199254740993.00000000000000000001")),
            "DECIMAL",
        );
        assert_eq!(d, Cell::Approx(s("9007199254740994.0")));
        assert_eq!(trex_value(&Cell::Exact(s("3")), "INT"), Cell::Exact(s("3")));
        // Dates and timestamps under trex's scan: text, then the reference's kind.
        let ts = trex_value(
            &Cell::Timestamp(s("2021-06-30 12:00:00.500000")),
            "LONGDATE",
        );
        assert_eq!(ts, Cell::Text(s("2021-06-30 12:00:00.5")));
        assert_eq!(
            conform(&ts, k(Kind::Timestamp), false),
            Cell::Timestamp(s("2021-06-30 12:00:00.500000"))
        );
        let day = trex_value(&Cell::Date(s("2020-01-15")), "DAYDATE");
        assert_eq!(day, Cell::Text(s("2020-01-15")));
        assert_eq!(
            conform(&day, k(Kind::Date), false),
            Cell::Date(s("2020-01-15"))
        );
        assert_eq!(
            trex_value(
                &Cell::Timestamp(s("2020-01-15 10:30:00.000000")),
                "TIMESTAMP_S"
            ),
            Cell::Text(s("2020-01-15 10:30:00"))
        );
        assert_eq!(
            trex_value(&Cell::Text(s("23:59:59")), "SECONDTIME"),
            Cell::Text(s("23:59:59"))
        );
        // What does not fit equals nothing of the reference; NULL stays NULL.
        assert!(matches!(
            conform(&Cell::Text(s("1")), k(Kind::Exact), false),
            Cell::Other(_)
        ));
        assert!(matches!(
            conform(&Cell::Exact(s("1")), None, false),
            Cell::Other(_)
        ));
        assert_eq!(conform(&Cell::Null, k(Kind::Text), false), Cell::Null);
        assert_eq!(
            conform(
                &Cell::Text(s("2020-01-15 10:30:00")),
                k(Kind::Timestamp),
                false
            ),
            Cell::Timestamp(s("2020-01-15 10:30:00.000000"))
        );
    }

    #[test]
    fn bound_values_never_show() {
        let secret = "sekret-3f6c0a2e";
        let binds = [
            Bound::Text(secret.to_string()),
            Bound::Integer(ParamType::Int32, 424_242),
            Bound::Null(ParamType::Int64),
        ];
        let shown = format!("{binds:?}");
        assert!(
            !shown.contains("sekret") && !shown.contains("424242"),
            "{shown}"
        );
        assert!(shown.contains("<15 bytes>"), "{shown}");
        let e = withheld(
            format!("Conversion Error: '{secret}' is not a number"),
            &binds,
        );
        assert!(!e.contains("sekret"), "{e}");
        assert!(e.starts_with("Conversion Error"), "{e}");
        let e = withheld(format!("[339] invalid number: {secret}"), &binds);
        assert!(e.starts_with("[339]") && !e.contains("sekret"), "{e}");
        assert_eq!(
            withheld("Parser Error: x".to_string(), &[]),
            "Parser Error: x"
        );
    }
}
