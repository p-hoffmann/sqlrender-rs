DROP TABLE IF EXISTS @cdm_database_schema.ex4_drug_exposure;

CREATE TABLE @cdm_database_schema.ex4_drug_exposure (
  drug_exposure_id INT,
  person_id INT,
  drug_concept_id INT,
  drug_exposure_start_date DATE,
  drug_exposure_end_date DATE
);

INSERT INTO @cdm_database_schema.ex4_drug_exposure
  (drug_exposure_id, person_id, drug_concept_id, drug_exposure_start_date, drug_exposure_end_date)
VALUES (1, 1, 100, '2020-01-01', '2020-01-31'),
       (2, 1, 100, '2020-03-01', '2020-03-05'),
       (3, 2, 100, '2020-01-10', '2020-06-10'),
       (4, 2, 200, '2020-02-01', '2020-02-02'),
       (5, 3, 200, '2021-05-01', '2021-05-01');

IF OBJECT_ID('tempdb..#exp', 'U') IS NOT NULL DROP TABLE #exp;

--HINT DISTRIBUTE_ON_KEY(person_id)
SELECT person_id,
       drug_concept_id,
       DATEDIFF(day, drug_exposure_start_date, drug_exposure_end_date) + 1 AS duration
INTO #exp
FROM @cdm_database_schema.ex4_drug_exposure;

IF OBJECT_ID('tempdb..#totals', 'U') IS NOT NULL DROP TABLE #totals;

SELECT person_id,
       drug_concept_id,
       SUM(duration) AS total_days,
       COUNT(*) AS n
INTO #totals
FROM #exp
GROUP BY person_id, drug_concept_id;

SELECT TOP 3 person_id,
       drug_concept_id,
       total_days,
       n,
       'P' + CAST(person_id AS VARCHAR(10)) + '-D' + CAST(drug_concept_id AS VARCHAR(10)) AS pd_key
FROM #totals
WHERE total_days > 1
ORDER BY total_days DESC, person_id;
