-- DataQualityDashboard's table_observation_period_overlap.sql (inst/sql/sql_server), rendered
-- without a cohort and without its back-to-back (DATEADD) branches: the violated rows count the
-- persons with overlapping periods, the denominator counts persons with
-- COUNT_BIG(DISTINCT cdmTable.person_id). Persons 1 and 2 have two periods each, so a lost
-- DISTINCT gives a denominator of 6 instead of 4.
DROP TABLE IF EXISTS @cdm_database_schema.ex9_observation_period;

CREATE TABLE @cdm_database_schema.ex9_observation_period (
  observation_period_id INT,
  person_id INT,
  observation_period_start_date DATE,
  observation_period_end_date DATE
);

INSERT INTO @cdm_database_schema.ex9_observation_period
  (observation_period_id, person_id, observation_period_start_date, observation_period_end_date)
VALUES (1, 1, '2010-01-01', '2012-12-31'),
       (2, 1, '2012-06-01', '2014-12-31'),
       (3, 2, '2010-01-01', '2010-12-31'),
       (4, 2, '2015-01-01', '2015-12-31'),
       (5, 3, '2011-01-01', '2011-12-31'),
       (6, 4, '2013-01-01', '2013-12-31');

SELECT
	num_violated_rows,
	CASE
		WHEN denominator.num_rows = 0 THEN 0
		ELSE 1.0*num_violated_rows/denominator.num_rows
	END AS pct_violated_rows,
    denominator.num_rows AS num_denominator_rows,
    all_rows.n AS num_periods
FROM
(
	SELECT
		COUNT_BIG(violated_rows.person_id) AS num_violated_rows
	FROM
	(
		SELECT DISTINCT
			cdmTable.person_id
		FROM @cdm_database_schema.ex9_observation_period cdmTable
		JOIN @cdm_database_schema.ex9_observation_period cdmTable2
		    ON cdmTable.person_id = cdmTable2.person_id
		    AND cdmTable.observation_period_id != cdmTable2.observation_period_id
		WHERE (cdmTable.observation_period_start_date <= cdmTable2.observation_period_end_date
		    AND cdmTable.observation_period_end_date >= cdmTable2.observation_period_start_date)
	) violated_rows
) violated_row_count,
(
	SELECT
		COUNT_BIG(DISTINCT cdmTable.person_id) AS num_rows
	FROM @cdm_database_schema.ex9_observation_period cdmTable
) denominator,
(
	SELECT COUNT_BIG(*) AS n FROM @cdm_database_schema.ex9_observation_period
) all_rows
ORDER BY num_violated_rows;
