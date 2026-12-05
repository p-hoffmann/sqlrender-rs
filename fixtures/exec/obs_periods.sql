-- NOTE: the observation dates are day-of-month aligned on purpose. DATEDIFF(month) is translated like
-- SqlRender does (full elapsed months via age()), whereas SQL Server counts month boundaries crossed,
-- e.g. 2012-01-31 -> 2012-02-01 is 1 on SQL Server but 0 here. Aligned dates give the same answer under
-- both semantics (and Oracle's MONTHS_BETWEEN, also SqlRender's translation, is a whole number only
-- for aligned dates). The divergence is tracked by the ignored test datediff_month_boundary.
-- (DATEDIFF(year) uses boundary counting on all targets.)
DROP TABLE IF EXISTS @cdm_database_schema.ex1_person;
DROP TABLE IF EXISTS @cdm_database_schema.ex1_observation_period;

CREATE TABLE @cdm_database_schema.ex1_person (
  person_id INT,
  gender_concept_id INT,
  year_of_birth INT
);

INSERT INTO @cdm_database_schema.ex1_person (person_id, gender_concept_id, year_of_birth)
VALUES (1, 8507, 1980), (2, 8532, 1975), (3, 8507, 1990), (4, 8532, 2001);

CREATE TABLE @cdm_database_schema.ex1_observation_period (
  person_id INT,
  observation_period_start_date DATE,
  observation_period_end_date DATE
);

INSERT INTO @cdm_database_schema.ex1_observation_period
  (person_id, observation_period_start_date, observation_period_end_date)
VALUES (1, '2010-01-01', '2015-03-01'),
       (2, '2012-06-30', '2012-07-31'),
       (3, '2018-12-31', '2020-01-31'),
       (4, '2005-05-05', '2005-05-05');

IF OBJECT_ID('tempdb..#obs_len', 'U') IS NOT NULL DROP TABLE #obs_len;

--HINT DISTRIBUTE_ON_KEY(person_id)
SELECT person_id,
       DATEDIFF(day, observation_period_start_date, observation_period_end_date) AS days_obs,
       DATEDIFF(month, observation_period_start_date, observation_period_end_date) AS months_obs,
       DATEDIFF(year, observation_period_start_date, observation_period_end_date) AS years_obs
INTO #obs_len
FROM @cdm_database_schema.ex1_observation_period;

SELECT TOP 3 p.person_id, p.gender_concept_id, o.days_obs, o.months_obs, o.years_obs
FROM @cdm_database_schema.ex1_person p
INNER JOIN #obs_len o ON p.person_id = o.person_id
ORDER BY o.days_obs DESC, p.person_id;
