-- FeatureExtraction's MeasObsValueAsConcept.sql shape: a covariate id computed with an integer
-- division and a measurement window DATEADD(day, -30, ...) .. DATEADD(day, 0, ...) around the
-- cohort start. On SQLite the division must not cost the DATEADD shift its string
-- concatenation ((0) || ' days'), or the window matches nothing.
DROP TABLE IF EXISTS @cdm_database_schema.ex8_measurement;

CREATE TABLE @cdm_database_schema.ex8_measurement (
  person_id INT,
  measurement_concept_id INT,
  measurement_date DATE
);

INSERT INTO @cdm_database_schema.ex8_measurement (person_id, measurement_concept_id, measurement_date)
VALUES (1, 100, '2020-02-12'),
       (1, 200, '2020-01-10'),
       (2, 200, '2020-05-13'),
       (2, 100, '2020-06-02');

DROP TABLE IF EXISTS @cdm_database_schema.ex8_cohort;

CREATE TABLE @cdm_database_schema.ex8_cohort (
  subject_id INT,
  cohort_start_date DATE
);

INSERT INTO @cdm_database_schema.ex8_cohort (subject_id, cohort_start_date)
VALUES (1, '2020-03-01'),
       (2, '2020-05-31');

SELECT m.person_id,
       CAST(m.measurement_concept_id * 1000 / 7 AS BIGINT) * 1000 + 716 AS covariate_id
FROM @cdm_database_schema.ex8_measurement m
INNER JOIN @cdm_database_schema.ex8_cohort c
  ON m.person_id = c.subject_id
WHERE m.measurement_date >= DATEADD(DAY, -30, c.cohort_start_date)
  AND m.measurement_date <= DATEADD(DAY, 0, c.cohort_start_date)
ORDER BY m.person_id;
