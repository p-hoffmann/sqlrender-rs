//! MINVALUE, MAXVALUE and TEMP are non-reserved words that OHDSI WebAPI uses as table aliases
//! and column qualifiers (Data Sources person and observation period reports, cohort
//! characterization). Every target must translate them and keep the alias.

use sqlrender_core::{translate, TargetDialect, TranslateOptions};

const CASES: &[(&str, &str)] = &[
    ("minvalue", "SELECT MinValue.x FROM t MinValue;"),
    ("maxvalue", "SELECT MaxValue.x FROM t MaxValue;"),
    ("temp", "SELECT temp.x FROM t temp;"),
    (
        "minvalue",
        "SELECT cast(CASE WHEN ar1.analysis_id = 3 THEN ar1.stratum_1 ELSE null END AS INT) - MinValue.MinValue AS intervalIndex
FROM (SELECT * FROM @results_schema.achilles_results WHERE analysis_id = 3) ar1,
  (SELECT min(cast(CASE WHEN analysis_id = 3 THEN stratum_1 ELSE null END AS INT)) AS MinValue
   FROM @results_schema.achilles_results WHERE analysis_id = 3) MinValue,
  (SELECT count_value FROM @results_schema.achilles_results WHERE analysis_id = 1) denom
ORDER BY ar1.stratum_1 ASC;",
    ),
    (
        "maxvalue",
        "SELECT MaxValue.MaxValue - ar1.count_value AS gap
FROM (SELECT * FROM s.achilles_results WHERE analysis_id = 3) ar1,
  (SELECT max(count_value) AS MaxValue FROM s.achilles_results WHERE analysis_id = 3) MaxValue;",
    ),
    (
        "temp",
        "SELECT c.concept_id, c.concept_name, temp.cnt
FROM @vocabulary_schema.concept c
JOIN (SELECT concept_id, SUM(cnt) AS cnt FROM (
    SELECT concept_id, COUNT(*) AS cnt FROM @cohort_database_schema.covariates GROUP BY concept_id
  ) u GROUP BY concept_id
) temp ON concept_id = temp.concept_id;",
    ),
];

#[test]
fn keyword_aliases_translate_for_every_target() {
    for &target in TargetDialect::all() {
        for (alias, sql) in CASES {
            let out = translate(sql, target, &TranslateOptions::default())
                .unwrap_or_else(|e| panic!("{}: {sql}\n{e}", target.name()));
            let flat = out
                .to_ascii_lowercase()
                .replace(['"', '`', '[', ']'], "")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            assert!(
                flat.contains(&format!("{alias}.")),
                "{}: qualifier {alias} lost:\n{out}",
                target.name()
            );
            assert!(
                flat.contains(&format!(" {alias} "))
                    || flat.contains(&format!(" {alias},"))
                    || flat.contains(&format!(" {alias};"))
                    || flat.ends_with(&format!(" {alias}")),
                "{}: alias {alias} lost:\n{out}",
                target.name()
            );
        }
    }
}
