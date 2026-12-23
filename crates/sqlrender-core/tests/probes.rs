//! The differential probes of `fixtures/probes` (format: `common::probe::format`), run on each
//! engine pair by `common::probe::runner`:
//!
//! - `matrix::probe_matrix_offline`: every pair whose source is DuckDB, translation only (the
//!   source runs each translated probe; no target engine). Runs everywhere.
//! - `matrix::probe_matrix` (ignored): every pair whose two engines connect (`PROBE_ENGINES`, a
//!   comma list of slugs, default `duckdb`; `PROBE_PAIRS` narrows the pairs to a comma list of
//!   `<from>><to>`). The db-exec `hana` job runs it with `PROBE_ENGINES=duckdb,hana`.
//! - `snapshot::probe_translations_snapshot`: the DuckDB to HANA translation of every probe,
//!   pinned in `fixtures/duckdb_to_hana/snapshot.txt`.
//!
//! Each pair's outcomes are printed (`pair <from>><to>: …`, a line per probe; with
//! `PROBE_SUMMARY` set, a table is appended to that file) and gated by
//! `expect/<from>-<to>.toml`.

mod common;

/// The probe format: probes, pairs, expectations, seeds and the names `qualify` gives tables.
mod format {
    use super::common::probe::exec_duckdb::duckdb_spelling;
    use super::common::probe::format::{
        fixture, pairs, parse_expectations, parse_pairs, parse_probe, parse_skip_tables, qualify,
        skip_tables, Emptiness, PairConfig, ParamType, Topology,
    };
    use super::common::probe::{seed_for, seed_statements};
    use sqlrender_core::engine::{Engine, Mode};
    use sqlrender_core::DuckDbParamType;

    /// The DuckDB names under trex's topology: the `h` catalog, then the schema and the table.
    fn trex_names(schema: &str, table: &str) -> Vec<String> {
        vec!["h".to_string(), schema.to_string(), table.to_string()]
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

    /// The pair `from`>`to` in `Exact` mode, each engine reading its own tables.
    fn native(from: Engine, to: Engine) -> PairConfig {
        PairConfig {
            from,
            to,
            mode: Mode::Exact,
            topology: Topology::Native,
            catalog_alias: None,
        }
    }

    #[test]
    fn pairs_hold_the_old_duckdb_to_hana_setup() {
        assert_eq!(
            pairs(),
            [
                PairConfig {
                    from: Engine::DuckDb,
                    to: Engine::Hana,
                    mode: Mode::Exact,
                    topology: Topology::TrexHanaScan,
                    catalog_alias: Some("h".to_string()),
                },
                PairConfig {
                    from: Engine::Hana,
                    to: Engine::DuckDb,
                    mode: Mode::Exact,
                    topology: Topology::Native,
                    catalog_alias: None,
                },
                native(Engine::DuckDb, Engine::PostgreSql),
                native(Engine::PostgreSql, Engine::DuckDb),
                native(Engine::Hana, Engine::PostgreSql),
                native(Engine::PostgreSql, Engine::Hana),
                native(Engine::DuckDb, Engine::SqlServer),
                native(Engine::SqlServer, Engine::DuckDb),
                native(Engine::DuckDb, Engine::Oracle),
                native(Engine::Oracle, Engine::DuckDb),
            ]
        );
        assert_eq!(pairs()[0].name(), "duckdb>hana");
        assert_eq!(pairs()[1].name(), "hana>duckdb");
        assert_eq!(pairs()[2].name(), "duckdb>postgresql");
        assert_eq!(pairs()[5].name(), "postgresql>hana");
        assert_eq!(pairs()[6].name(), "duckdb>sqlserver");
        assert_eq!(pairs()[7].name(), "sqlserver>duckdb");
        assert_eq!(pairs()[8].name(), "duckdb>oracle");
        assert_eq!(pairs()[9].name(), "oracle>duckdb");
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

    /// `rows` with each empty text as `NULL`, as Oracle stores it.
    fn empty_as_null(rows: &Rows) -> Rows {
        Rows {
            columns: rows.columns.clone(),
            rows: rows
                .rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|c| match c {
                            Cell::Text(t) if t.is_empty() => Cell::Null,
                            c => c.clone(),
                        })
                        .collect()
                })
                .collect(),
        }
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
    /// (ignoring case). Values are converted across kinds (`conform`'s `convert`): the seeds
    /// hold the same data in each engine's nearest type (Oracle's `NUMBER(1)` flag, its `DATE`).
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
        let want = conform_rows(&reference.rows, &kinds, false, false, true);
        let have = conform_rows(&other.rows, &kinds, false, false, true);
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
                            // Oracle stores the empty text as NULL (`empty_is_null`).
                            Topology::Native if engine == Engine::Oracle => {
                                same_rows(&empty_as_null(own), &rows)
                            }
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
        // DuckDB's own cast of the same DOUBLE (outer_decimal_cast).
        assert!(cast_removes("DOUBLE", "DECIMAL(18,3)"));
        assert!(!cast_removes("DOUBLE", "DECIMAL"));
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

    /// The SQL Server executor's forms, without a server: each `?` outside literals, quoted
    /// names and comments bound as `@Pk`; a decimal with its scale's digits; a `DATETIME2` with
    /// its seventh digit where it is not zero; a `DATE` from SQL Server's epoch.
    #[test]
    fn sqlserver_forms() {
        use super::common::probe::exec_mssql::{
            decimal_text, hundred_nanos, mssql_cell, numbered, timestamp_text,
        };
        use tiberius::time::Date;
        use tiberius::ColumnData;
        assert_eq!(
            numbered("SELECT ?, '?', [a?], \"b?\" -- ?\n, ? /* ? */ FROM t WHERE x = 'it''s ?'"),
            "SELECT @P1, '?', [a?], \"b?\" -- ?\n, @P2 /* ? */ FROM t WHERE x = 'it''s ?'"
        );
        assert_eq!(decimal_text(12345, 2), "123.45");
        assert_eq!(decimal_text(-5, 3), "-0.005");
        assert_eq!(decimal_text(7, 0), "7");
        assert_eq!(hundred_nanos(5, 6), Some(50));
        assert_eq!(timestamp_text(1, 10_000_001), "1970-01-02 00:00:01.0000001");
        assert_eq!(timestamp_text(0, 5_000_000), "1970-01-01 00:00:00.500000");
        // 2020-02-14: 737_468 days after 0001-01-01.
        assert_eq!(
            mssql_cell(&ColumnData::Date(Some(Date::new(737_468)))),
            Cell::Date(s("2020-02-14"))
        );
        assert_eq!(mssql_cell(&ColumnData::I32(None)), Cell::Null);
        assert_eq!(mssql_cell(&ColumnData::Bit(Some(true))), Cell::Bool(true));
    }

    /// The Oracle executor's forms, without a server: each `?`, `:n` or `$n` outside literals,
    /// quoted names and comments bound as `:k` in order (a repeated parameter bound again); a
    /// `DATE` as the timestamp it is; a `NUMBER` with its digits; the names a seed creates.
    #[test]
    fn oracle_forms() {
        use super::common::probe::exec_oracle::{
            catalog_type, created_table, exact_floats, markers, ora_message, oracle_cell,
            oracle_config, spelled,
        };
        use oracle_rs::types::{OracleDate, OracleNumber};
        use oracle_rs::{OracleType, Value};
        assert_eq!(
            markers(
                "SELECT ?, '?', \"b?\" -- ?\n, ? /* ? */ FROM t WHERE x = 'it''s ?'",
                2
            ),
            Ok((
                s("SELECT :1, '?', \"b?\" -- ?\n, :2 /* ? */ FROM t WHERE x = 'it''s ?'"),
                vec![0, 1]
            ))
        );
        assert_eq!(
            markers("SELECT :2, $1, :2 FROM t", 2),
            Ok((s("SELECT :1, :2, :3 FROM t"), vec![1, 0, 1]))
        );
        assert!(markers("SELECT ?, :1 FROM t", 1).is_err());
        assert!(markers("SELECT :3 FROM t", 2).is_err());
        assert!(markers("SELECT ?, ? FROM t", 1).is_err());
        let date = Value::Date(OracleDate {
            year: 2020,
            month: 2,
            day: 14,
            hour: 0,
            minute: 0,
            second: 0,
        });
        assert_eq!(
            oracle_cell(&date, OracleType::Date),
            Cell::Timestamp(s("2020-02-14 00:00:00.000000"))
        );
        // oracle-rs's query path: a NUMBER as its decimal text.
        let n = |v: &str| oracle_cell(&Value::String(s(v)), OracleType::Number);
        assert_eq!(n("7"), Cell::Exact(s("7")));
        assert_eq!(n("-0.25"), Cell::Exact(s("-0.25")));
        assert!(matches!(n(""), Cell::Other(_)));
        assert_eq!(
            oracle_cell(&Value::String(s("7")), OracleType::Varchar),
            Cell::Text(s("7"))
        );
        assert_eq!(
            oracle_cell(&Value::Integer(7), OracleType::Number),
            Cell::Exact(s("7"))
        );
        assert_eq!(
            oracle_cell(&Value::Number(OracleNumber::new("1.5")), OracleType::Number),
            Cell::Exact(s("1.5"))
        );
        // A BINARY_DOUBLE as UTL_RAW.CAST_FROM_BINARY_DOUBLE's big-endian bits.
        let bits = |x: f64| Value::Bytes(x.to_be_bytes().to_vec());
        assert_eq!(
            oracle_cell(&bits(0.1), OracleType::BinaryDouble),
            Cell::Approx(s("0.1"))
        );
        assert_eq!(
            oracle_cell(&bits(-0.0), OracleType::BinaryDouble),
            Cell::Approx(s("-0.0"))
        );
        assert!(matches!(
            oracle_cell(&Value::String(s("?")), OracleType::BinaryDouble),
            Cell::Other(_)
        ));
        assert_eq!(
            oracle_cell(
                &Value::Bytes(2.5f32.to_be_bytes().to_vec()),
                OracleType::BinaryFloat
            ),
            Cell::Approx(s("2.5"))
        );
        assert_eq!(
            oracle_cell(&Value::String(s("\u{1}")), OracleType::Boolean),
            Cell::Bool(true)
        );
        assert_eq!(oracle_cell(&Value::Null, OracleType::Number), Cell::Null);
        assert_eq!(
            exact_floats(
                "SELECT id, f FROM t ORDER BY f",
                &[OracleType::Number, OracleType::BinaryDouble]
            ),
            Some(s(
                "WITH Q_ (C1, C2) AS (SELECT id, f FROM t ORDER BY f) SELECT C1, \
                 UTL_RAW.CAST_FROM_BINARY_DOUBLE(C2) FROM (SELECT ROWNUM AS RN_, Q_.* FROM Q_) \
                 ORDER BY RN_"
            ))
        );
        assert_eq!(
            exact_floats("SELECT id FROM t", &[OracleType::Number]),
            None
        );
        assert_eq!(
            ora_message("ORA-00904: \"B\".\"V\": invalid identifier\n").as_deref(),
            Some("[ORA-00904] \"B\".\"V\": invalid identifier")
        );
        assert_eq!(ora_message("no error"), None);
        assert_eq!(
            catalog_type("NUMBER", Some(10), Some(0), None),
            "NUMBER(10,0)"
        );
        assert_eq!(catalog_type("NUMBER", None, Some(0), None), "NUMBER(*,0)");
        assert_eq!(catalog_type("NUMBER", None, None, None), "NUMBER");
        assert_eq!(
            catalog_type("VARCHAR2", None, None, Some(50)),
            "VARCHAR2(50)"
        );
        assert_eq!(
            catalog_type("TIMESTAMP(6)", None, Some(6), None),
            "TIMESTAMP(6)"
        );
        assert_eq!(
            created_table("CREATE TABLE nums (id NUMBER(10))"),
            Some(s("NUMS"))
        );
        assert_eq!(
            created_table("CREATE TABLE \"Mixed\" (\"Id\" NUMBER(10))"),
            Some(s("Mixed"))
        );
        assert_eq!(created_table("INSERT INTO nums VALUES (1)"), None);
        assert_eq!(spelled("probe"), "PROBE");
        assert_eq!(spelled("Mixed"), "Mixed");
        assert!(oracle_config("oracle://probe:pw@localhost:1521/FREEPDB1").is_some());
        assert!(oracle_config("postgres://a:b@c:1/d").is_none());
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
            conform(&Cell::Exact(s("1.50")), k(Kind::Exact), false, true),
            Cell::Exact(s("1.5"))
        );
        assert_eq!(
            conform(&Cell::Exact(s("7")), k(Kind::Approx), false, true),
            Cell::Approx(s("7.0"))
        );
        assert_eq!(
            conform(&Cell::Approx(s("2.5")), k(Kind::Exact), false, true),
            Cell::Exact(s("2.5"))
        );
        assert_eq!(
            conform(&Cell::Approx(s("0.1")), k(Kind::Approx), true, true),
            Cell::Approx(approx(0.1))
        );
        assert_eq!(
            conform(&Cell::Approx(s("-0.0")), k(Kind::Approx), false, true),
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
            conform(&ts, k(Kind::Timestamp), false, true),
            Cell::Timestamp(s("2021-06-30 12:00:00.500000"))
        );
        let day = trex_value(&Cell::Date(s("2020-01-15")), "DAYDATE");
        assert_eq!(day, Cell::Text(s("2020-01-15")));
        assert_eq!(
            conform(&day, k(Kind::Date), false, true),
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
            conform(&Cell::Text(s("1")), k(Kind::Exact), false, true),
            Cell::Other(_)
        ));
        assert!(matches!(
            conform(&Cell::Exact(s("1")), None, false, true),
            Cell::Other(_)
        ));
        assert_eq!(conform(&Cell::Null, k(Kind::Text), false, true), Cell::Null);
        assert_eq!(
            conform(
                &Cell::Text(s("2020-01-15 10:30:00")),
                k(Kind::Timestamp),
                false,
                true
            ),
            Cell::Timestamp(s("2020-01-15 10:30:00.000000"))
        );
    }

    /// On a native pair a value of another kind is never converted: a float for an exact
    /// number, `0`/`1` for a boolean, a text for a date or timestamp, a timestamp at midnight for
    /// a date each equal nothing; values of their own kind are as with `convert`.
    #[test]
    fn native_values_keep_their_kind() {
        let k = Some;
        for (cell, kind) in [
            (Cell::Approx(s("2.5")), Kind::Exact),
            (Cell::Exact(s("1")), Kind::Bool),
            (Cell::Text(s("2020-01-15")), Kind::Date),
            (Cell::Text(s("2020-01-15 10:30:00")), Kind::Timestamp),
            (Cell::Timestamp(s("2020-01-15 00:00:00.000000")), Kind::Date),
        ] {
            assert!(
                matches!(conform(&cell, k(kind), false, false), Cell::Other(_)),
                "{cell:?} as {kind:?}"
            );
            assert!(
                !matches!(conform(&cell, k(kind), false, true), Cell::Other(_)),
                "{cell:?} as {kind:?}"
            );
        }
        assert_eq!(
            conform(&Cell::Exact(s("1.50")), k(Kind::Exact), false, false),
            Cell::Exact(s("1.5"))
        );
        assert_eq!(
            conform(&Cell::Date(s("2020-01-15")), k(Kind::Date), false, false),
            Cell::Date(s("2020-01-15"))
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

/// The DuckDB to HANA translation of every probe, pinned.
mod snapshot {
    use super::common::fixtures_dir;
    use super::common::probe::exec_duckdb::DuckDb;
    use super::common::probe::exec_hana;
    use super::common::probe::format::{pairs, probes, qualify, text_for, Topology};
    use super::common::probe::runner::{param_types, pushdown, TargetCatalog, Unconnected};
    use super::common::probe::{seed_for, Executor};
    use sqlrender_core::engine::Engine;
    use std::fmt::Write as _;

    /// The translation of every probe, pinned byte for byte (never a parameter value): each later
    /// refactor must leave `fixtures/duckdb_to_hana/snapshot.txt` unchanged. Translated as the
    /// offline check translates: the DuckDB text under trex's topology (`h.probe.<table>`),
    /// against the catalog HANA has after its seed, derived from DuckDB's
    /// (`DuckDb::like_hana`). Re-bless with `SNAPSHOT_BLESS=1` and review the diff.
    #[test]
    fn probe_translations_snapshot() {
        let pair = pairs()
            .into_iter()
            .find(|p| p.from == Engine::DuckDb && p.to == Engine::Hana)
            .expect("pair duckdb>hana in pairs.toml");
        assert_eq!(pair.topology, Topology::TrexHanaScan);
        let mut duck = DuckDb::open().unwrap_or_else(|e| panic!("DuckDB: {e}"));
        duck.seed(&seed_for(Engine::DuckDb))
            .unwrap_or_else(|e| panic!("{e}"));
        let catalog = TargetCatalog {
            schema: exec_hana::SCHEMA.to_string(),
            tables: duck.like_hana(),
            source: None,
        };
        duck.source_view(pair.topology, &Unconnected(Engine::Hana))
            .unwrap_or_else(|e| panic!("{e}"));
        let mut text = String::new();
        for probe in probes() {
            writeln!(text, "== {}", probe.id).unwrap();
            let sql = text_for(&probe, Engine::DuckDb)
                .and_then(|written| {
                    qualify(&written, Engine::DuckDb, &|s: &str, t: &str| {
                        duck.names(s, t)
                    })
                })
                .unwrap_or_else(|e| panic!("{}: {e}", probe.id));
            match pushdown(&pair, &sql, &catalog, &param_types(&probe))
                .unwrap_or_else(|e| panic!("{e}"))
            {
                Ok(p) => {
                    writeln!(text, "{}", p.sql).unwrap();
                    let params: Vec<String> = p
                        .params
                        .iter()
                        .map(|r| format!("{:?}/{}/{}", r.param_type, r.used, r.ascii))
                        .collect();
                    writeln!(
                        text,
                        "columns={} binds={:?} params=[{}]",
                        p.columns,
                        p.binds,
                        params.join(", ")
                    )
                    .unwrap();
                }
                Err(e) => writeln!(text, "error: {e}").unwrap(),
            }
        }
        let path = fixtures_dir().join("duckdb_to_hana/snapshot.txt");
        if std::env::var_os("SNAPSHOT_BLESS").is_some() {
            std::fs::write(&path, &text).unwrap_or_else(|e| panic!("{path:?}: {e}"));
            return;
        }
        let expected = std::fs::read_to_string(&path).unwrap_or_else(|_| {
            panic!("{path:?} is missing: bless it with SNAPSHOT_BLESS=1 and review the file")
        });
        if text != expected {
            let now: Vec<&str> = text.split("\n== ").collect();
            let then: Vec<&str> = expected.split("\n== ").collect();
            let first = now
                .iter()
                .zip(then.iter())
                .find(|(a, b)| a != b)
                .map(|(a, _)| {
                    a.lines()
                        .next()
                        .unwrap_or("")
                        .trim_start_matches("== ")
                        .to_string()
                })
                .unwrap_or_else(|| "(probes added or removed)".to_string());
            panic!(
                "the DuckDB to HANA translations differ from {path:?}; first differing probe: \
                 {first} ({} probes now, {} in the snapshot); re-bless with SNAPSHOT_BLESS=1 if \
                 intended",
                now.len(),
                then.len()
            );
        }
    }
}

/// Every pair's probes, run and gated by `expect/<from>-<to>.toml`.
mod matrix {
    use super::common::probe::cells::Cell;
    use super::common::probe::exec_duckdb::DuckDb;
    use super::common::probe::format::{
        expectations, pairs, parse_expectations, parse_probe, probes, Probe, Topology,
    };
    use super::common::probe::runner::{
        gate, gate_as, offline_catalog, report, report_as, report_text, run_pair, selected_pairs,
        Outcome,
    };
    use super::common::probe::{connect, seed_for, Bound, Executor, Rows, Table};
    use serde_json::json;
    use sqlrender_core::engine::Engine;

    /// Every pair whose source is DuckDB and whose target's catalog derives from DuckDB's seed
    /// ([`offline_catalog`]), translation only: each probe is translated against that catalog,
    /// and DuckDB runs every translated one (it returns its rows, as many columns as the
    /// translation). No target engine.
    #[test]
    fn probe_matrix_offline() {
        let probes = probes();
        let mut problems: Vec<String> = Vec::new();
        for pair in selected_pairs() {
            if pair.from != Engine::DuckDb {
                println!(
                    "skipped pair {} (translation only): its source is not DuckDB",
                    pair.name()
                );
                continue;
            }
            if let Err(e) = offline_catalog(&pair, Vec::new()) {
                println!("skipped pair {} (translation only): {e}", pair.name());
                continue;
            }
            let mut duck = connect(Engine::DuckDb).expect("DuckDB always connects");
            let outcomes = run_pair(&pair, &probes, duck.as_mut(), None);
            report_as(&pair, &outcomes, " (translation only)");
            if let Err(e) = gate_as(&pair, &outcomes, &expectations(pair.from, pair.to), true) {
                problems.push(e);
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n\n"));
    }

    /// A probe listed under `[target-error]` agrees offline (the target, where its error shows,
    /// did not run): the translation-only gate accepts it. On both engines, the same agreement
    /// means the target no longer errs: "remove" it. Unlisted, it agrees everywhere.
    #[test]
    fn offline_gate_accepts_listed_target_errors() {
        let pair = pairs()
            .into_iter()
            .find(|p| p.name() == "duckdb>hana")
            .expect("pair duckdb>hana in pairs.toml");
        let exp = parse_expectations("[target-error]\n\"a\" = { error = \"[339]\" }\n").unwrap();
        let agrees = vec![("a".to_string(), Outcome::Agrees)];
        assert_eq!(gate_as(&pair, &agrees, &exp, true), Ok(()));
        let online = gate(&pair, &agrees, &exp).expect_err("a listed target error that agrees");
        assert!(online.contains("remove a"), "{online}");
        let errs = vec![(
            "a".to_string(),
            Outcome::TargetError("[339] invalid number".to_string()),
        )];
        assert_eq!(gate(&pair, &errs, &exp), Ok(()));
        let unlisted = parse_expectations("").unwrap();
        assert_eq!(gate_as(&pair, &agrees, &unlisted, true), Ok(()));
        assert_eq!(gate(&pair, &agrees, &unlisted), Ok(()));
    }

    /// `[target-error]` is trex's only: on a native pair a target error fails, and an entry
    /// under `[target-error]` is a problem even where nothing errs.
    #[test]
    fn native_gate_rejects_target_errors() {
        let pair = pairs()
            .into_iter()
            .find(|p| p.name() == "duckdb>postgresql")
            .expect("pair duckdb>postgresql in pairs.toml");
        let listed = parse_expectations("[target-error]\n\"a\" = { error = \"[42\" }\n").unwrap();
        let errs = vec![(
            "a".to_string(),
            Outcome::TargetError("[42883] no such function".to_string()),
        )];
        let err = gate(&pair, &errs, &listed).expect_err("a native target error");
        assert!(err.contains("FAILED a"), "{err}");
        assert!(err.contains("never accepts"), "{err}");
        let unlisted = parse_expectations("").unwrap();
        let err = gate(&pair, &errs, &unlisted).expect_err("an unlisted native target error");
        assert!(err.contains("FAILED a"), "{err}");
        let agrees = vec![("a".to_string(), Outcome::Agrees)];
        let err =
            gate_as(&pair, &agrees, &listed, true).expect_err("a native [target-error] entry");
        assert!(err.contains("never accepts"), "{err}");
        assert_eq!(gate(&pair, &agrees, &unlisted), Ok(()));
    }

    /// The slot of `engine` in `engines`.
    fn slot(engines: &[(Engine, Option<Box<dyn Executor>>)], engine: Engine) -> usize {
        engines
            .iter()
            .position(|(e, _)| *e == engine)
            .expect("connected above")
    }

    /// Every pair whose two engines connect (`PROBE_ENGINES`): each probe on both, compared by
    /// value. Each engine is connected once, and its executor reused by every pair.
    #[test]
    #[ignore = "needs the engines PROBE_ENGINES names; run with --include-ignored"]
    fn probe_matrix() {
        let probes = probes();
        let pairs = selected_pairs();
        let mut engines: Vec<(Engine, Option<Box<dyn Executor>>)> = Vec::new();
        for pair in &pairs {
            for engine in [pair.from, pair.to] {
                if !engines.iter().any(|(e, _)| *e == engine) {
                    engines.push((engine, connect(engine)));
                }
            }
        }
        let mut problems: Vec<String> = Vec::new();
        for pair in &pairs {
            let (f, t) = (slot(&engines, pair.from), slot(&engines, pair.to));
            let (from, to) = (engines[f].1.take(), engines[t].1.take());
            match (from, to) {
                (Some(mut from), Some(mut to)) => {
                    let target: &mut dyn Executor = to.as_mut();
                    let outcomes = run_pair(pair, &probes, from.as_mut(), Some(target));
                    report(pair, &outcomes);
                    if let Err(e) = gate(pair, &outcomes, &expectations(pair.from, pair.to)) {
                        problems.push(e);
                    }
                    engines[f].1 = Some(from);
                    engines[t].1 = Some(to);
                }
                (from, to) => {
                    let missing: Vec<&str> = [(pair.from, from.is_none()), (pair.to, to.is_none())]
                        .into_iter()
                        .filter(|(_, none)| *none)
                        .map(|(e, _)| e.slug())
                        .collect();
                    println!(
                        "skipped pair {}: {} not connected",
                        pair.name(),
                        missing.join(", ")
                    );
                    engines[f].1 = from;
                    engines[t].1 = to;
                }
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n\n"));
    }

    /// A target that leaks: its error quotes the secret, or its rows hold it (differently from
    /// DuckDB's).
    struct Leaky {
        tables: Vec<Table>,
        secret: String,
        error: bool,
    }

    impl Executor for Leaky {
        fn engine(&self) -> Engine {
            Engine::Hana
        }

        fn seed(&mut self, _statements: &[String]) -> Result<(), String> {
            Ok(())
        }

        fn names(&self, schema: &str, table: &str) -> Vec<String> {
            vec![schema.to_uppercase(), table.to_uppercase()]
        }

        fn catalog(&self, _schema: &str) -> Vec<Table> {
            self.tables.clone()
        }

        fn query(&mut self, _sql: &str, _binds: &[Bound]) -> Result<Rows, String> {
            if self.error {
                return Err(format!("[339] invalid number: '{}'", self.secret));
            }
            Ok(Rows {
                columns: vec![
                    ("c1".to_string(), "INT".to_string()),
                    ("c2".to_string(), "NVARCHAR".to_string()),
                ],
                rows: vec![
                    vec![
                        Cell::Exact("1".to_string()),
                        Cell::Text(self.secret.clone()),
                    ],
                    vec![
                        Cell::Exact("9".to_string()),
                        Cell::Text(format!("{}!", self.secret)),
                    ],
                ],
            })
        }

        fn source_view(
            &mut self,
            _topology: Topology,
            _target: &dyn Executor,
        ) -> Result<(), String> {
            Ok(())
        }
    }

    /// A random-looking UUID (no crate for it here).
    fn pseudo_uuid() -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let n = nanos ^ (u128::from(std::process::id()) << 64);
        let h = format!("{n:032x}");
        format!(
            "{}-{}-{}-{}-{}",
            &h[0..8],
            &h[8..12],
            &h[12..16],
            &h[16..20],
            &h[20..32]
        )
    }

    /// A text parameter's value (`sekret-<uuid>`) never shows in an outcome or a report: not
    /// in DuckDB's error of a probe that fails there (an INTEGER overflow, whose message quotes
    /// the operands: the int32 parameter's value is withheld too), not in a target's error that
    /// quotes it, not in rows that hold it. A `<N bytes>` length would be allowed.
    #[test]
    fn errors_never_show_values() {
        let uuid = pseudo_uuid();
        let secret = format!("sekret-{uuid}");
        let pair = pairs()
            .into_iter()
            .find(|p| p.name() == "duckdb>hana")
            .expect("pair duckdb>hana in pairs.toml");
        let probe = |id: &str, sql: &str, params: serde_json::Value| -> Probe {
            let line = json!({"id": id, "sql": sql, "params": params}).to_string();
            parse_probe(&line).unwrap_or_else(|e| panic!("{e}"))
        };
        let probes = vec![
            // 7 + 2147483647 overflows INTEGER on DuckDB.
            probe(
                "secret-overflow",
                "SELECT id, $1 AS label, i + $2 AS v FROM probe.nums WHERE id = 1",
                json!([
                    {"type": "varchar", "value": secret},
                    {"type": "int32", "value": 2147483647}
                ]),
            ),
            // DuckDB's rows hold the value.
            probe(
                "secret-echo",
                "SELECT id, $1 AS label FROM probe.texts WHERE id < 3",
                json!([{"type": "varchar", "value": secret}]),
            ),
        ];
        let mut shown: Vec<String> = Vec::new();

        let mut duck = DuckDb::open().unwrap_or_else(|e| panic!("{e}"));
        let offline = run_pair(&pair, &probes, &mut duck, None);
        assert!(
            matches!(&offline[0].1, Outcome::Fails(why) if why.contains("message withheld")),
            "secret-overflow fails on DuckDB, its message withheld"
        );
        assert_eq!(offline[1].1, Outcome::Agrees, "secret-echo translates");
        // Not vacuous: DuckDB's own error of that overflow (no values bound, so nothing withheld)
        // quotes the operand the int32 parameter carries.
        match duck.query(
            "SELECT id, i + 2147483647 AS v FROM h.probe.nums WHERE id = 1",
            &[],
        ) {
            Ok(_) => panic!("the INTEGER overflow did not fail on DuckDB"),
            Err(raw) => assert!(
                raw.contains("2147483647"),
                "DuckDB's overflow error does not quote its operand: {raw}"
            ),
        }
        shown.push(format!("{offline:?}"));
        let (text, summary) = report_text(&pair, &offline, "");
        shown.extend([text, summary]);

        let mut seeded = DuckDb::open().unwrap_or_else(|e| panic!("{e}"));
        seeded
            .seed(&seed_for(Engine::DuckDb))
            .unwrap_or_else(|e| panic!("{e}"));
        let tables = seeded.like_hana();
        for error in [true, false] {
            let mut leaky = Leaky {
                tables: tables.clone(),
                secret: secret.clone(),
                error,
            };
            let mut duck = DuckDb::open().unwrap_or_else(|e| panic!("{e}"));
            let target: &mut dyn Executor = &mut leaky;
            let outcomes = run_pair(&pair, &probes[1..], &mut duck, Some(target));
            let ok = match &outcomes[0].1 {
                Outcome::TargetError(e) => {
                    error && e.starts_with("[339]") && e.contains("message withheld")
                }
                Outcome::Fails(why) => !error && why.contains("values withheld"),
                _ => false,
            };
            assert!(
                ok,
                "secret-echo with a leaking target (error: {error}): a {} outcome",
                match &outcomes[0].1 {
                    Outcome::TargetError(_) => "target-error",
                    Outcome::Fails(_) => "failed",
                    _ => "other",
                }
            );
            shown.push(format!("{outcomes:?}"));
            let (text, summary) = report_text(&pair, &outcomes, "");
            shown.extend([text, summary]);
        }
        for text in &shown {
            assert!(
                !text.contains(&secret) && !text.contains(&uuid) && !text.contains("2147483647"),
                "a parameter value shows in an outcome or a report"
            );
        }
    }
}
