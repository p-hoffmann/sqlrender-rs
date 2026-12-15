# HANA corpus fixtures

- `corpus.jsonl`, `corpus.meta.json`: HANA statements captured from D2E query-gen with `tools/hana/capture.ts`. As in production, the censoring threshold is the config's `minCohortSize` as a number (inlined), and concept-set filters are replaced by concept ids (the most frequent Eunomia id of the column) before query generation. A re-capture keeps the id of every source case already in the corpus.
- `expected_rows/<id>.json`: what HANA Express returns for each corpus statement over the Eunomia GiBleed CDM (synthetic data), or HANA's error for a statement it rejects. `expected_rows/_meta.json` records the corpus commit, the data, the image digest, the fixed parameter values per type, and the counts (ok with rows / ok empty / DML / rejected / ordered / ordered with ties).
- `probes.jsonl`: self-contained HANA SELECTs over literals and `FROM DUMMY` (no CDM tables), each `{id, sql, checks}`, with optional `setup`/`teardown` statements (the sequence probes). They pin function semantics the HANA to PostgreSQL/DuckDB mappings depend on. `probe_rows/<id>.json` has the same format as `expected_rows` (`status` ok with columns, types and rows, or HANA's `error`); the types are HANA's result column types. The `HANA ground truth` workflow runs them with the corpus, from the same commit, and uploads `probe_rows/` in the same artifact.

## Refreshing

Run the `HANA ground truth` workflow in OHDSI/Data2Evidence (`.github/workflows/hana-ground-truth.yml`, with `CORPUS_SHA` set to the corpus commit), then replace `expected_rows/` with the `expected_rows` folder of its `hana-expected-rows` artifact (`gh run download <run> -R OHDSI/Data2Evidence -n hana-expected-rows`). Never fetched during a build.

## Comparing against these rows

- `"ordered": false` (no ORDER BY on the outermost query; an ORDER BY inside a CTE or subquery does not count): compare as multisets.
- `"ordered": true, "ties": false`: compare as sequences.
- `"ordered": true, "ties": true` (adjacent rows equal on the sort keys, or a sort key that is not an output column): split both sides into runs of equal sort keys, compare the runs in sequence and each run as a multiset; where the keys are not output columns, compare as a multiset.
- DOUBLE, REAL and DECIMAL columns (`columns[].type`) need a numeric tolerance; decimals are stored as plain strings (`format(v, "f")`).
- Empty results are weak evidence: most come from the fixed text parameter `'1'` matching nothing. Rejected statements (`"status": "error"`) are mostly D2E config fragments that are not valid on their own. Report how many comparisons have non-empty rows.
- Rows inserted into the plugin patient table (`"#MRI_PLUGIN_abc123"`, a local temporary table) stayed there after the rollback, so later statements saw them (hana-0093 sees the 10 rows hana-0091 inserted). A comparison has to keep those INSERTs too. hana-0091 and hana-0640 pick their 10 cohort members by `LIMIT 10 OFFSET 10` without ORDER BY; `corpus_runs_on_eunomia` compares them by the rows they change, rolls them back and inserts the members HANA picked (person ids 80, 149, 343, 371, 393, 421, 442, 518, 539, 616, read from hana-0093's rows).

## Corpus gate (Task 6)

- `known_unsupported.toml`: per target and construct, the statements HANA runs that do not translate (`corpus_translates` in `tests/hana_corpus.rs`, a ratchet). `hana_rejected` lists the statements HANA itself rejects; they are not gated.
- `snapshots/<target>.txt`: the translation of every statement that translates, for PostgreSQL and DuckDB (`corpus_snapshots`; re-bless with `SNAPSHOT_BLESS=1`). The other targets reject HANA input, so `known_unsupported.toml` lists every statement for them. A failing CI run uploads the files it would accept as the `hana-gate` artifact.
- `accepted_differences.toml`: statements whose PostgreSQL or DuckDB rows differ from these rows, in groups with the reason, `bug = true` where the translation is wrong, and `error`, a text the difference must contain. `corpus_runs_on_eunomia` (`tests/hana_eunomia.rs`, db-exec workflow) loads Eunomia with `tools/hana/eunomia_setup.py`, compares as above (numbers to 10 significant digits) and uploads each result as the `hana-eunomia` artifact. Ties are compared as runs of equal sort keys (the keys found as D2E's workflow finds them). The job summary also compares D2E's legacy translation (`legacy_postgresql`, `legacy_duckdb`) with these rows; that part never fails.
