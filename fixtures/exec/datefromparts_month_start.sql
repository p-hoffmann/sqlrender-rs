-- DATEFROMPARTS over YEAR() / MONTH() of a date column, as Achilles analyses 110 and 1410-1412
-- write it. On PostgreSQL 14+ EXTRACT returns numeric, and make_date takes only integers.
DROP TABLE IF EXISTS @cdm_database_schema.ex7_month_start;

CREATE TABLE @cdm_database_schema.ex7_month_start (
  person_id INT,
  observation_period_start_date DATE
);

INSERT INTO @cdm_database_schema.ex7_month_start (person_id, observation_period_start_date)
VALUES (1, '2019-11-30'),
       (2, '2020-02-29'),
       (3, '2021-01-01');

SELECT person_id,
  DATEFROMPARTS(YEAR(op.observation_period_start_date), MONTH(op.observation_period_start_date), 1) AS obs_month_start
FROM @cdm_database_schema.ex7_month_start op
ORDER BY person_id;
