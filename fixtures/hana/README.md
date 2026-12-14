# HANA corpus fixtures

- `corpus.jsonl`, `corpus.meta.json`: HANA statements captured from D2E query-gen with `tools/hana/capture.ts`.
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
