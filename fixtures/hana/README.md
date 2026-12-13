# HANA corpus fixtures

- `corpus.jsonl`, `corpus.meta.json`: HANA statements captured from D2E query-gen with `tools/hana/capture.ts`.
- `expected_rows/<id>.json`: what HANA Express returns for each corpus statement over the Eunomia GiBleed CDM (synthetic data), or HANA's error for a statement it rejects; `expected_rows/_meta.json` records the corpus commit, data, image and the fixed parameter values. To refresh, run the `HANA ground truth` workflow in OHDSI/Data2Evidence (`.github/workflows/hana-ground-truth.yml`, with `CORPUS_SHA` set to the corpus commit), then replace the directory with the `expected_rows` folder of its `hana-expected-rows` artifact (`gh run download <run> -R OHDSI/Data2Evidence -n hana-expected-rows`). Never fetched during a build.
