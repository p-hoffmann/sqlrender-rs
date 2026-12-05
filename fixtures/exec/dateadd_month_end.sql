-- DATEADD(month) from the end of a month. SQL Server keeps the day of month where the target
-- month has it (2019-11-30 -> 2019-12-30) and otherwise takes that month's last day; so do
-- PostgreSQL, DuckDB and SQLite as translated. Oracle's ADD_MONTHS (SqlRender's translation)
-- maps a month's last day to the next month's last day (2019-11-30 -> 2019-12-31): that known
-- gap keeps this script ignored on Oracle. Expected values below are the SQL Server answers.
DROP TABLE IF EXISTS @cdm_database_schema.ex6_month_end;

CREATE TABLE @cdm_database_schema.ex6_month_end (
  span_id INT,
  start_date DATE
);

INSERT INTO @cdm_database_schema.ex6_month_end (span_id, start_date)
VALUES (1, '2019-11-30'),
       (2, '2019-04-30'),
       (3, '2020-02-29');

SELECT span_id, DATEADD(month, 1, start_date) AS shifted
FROM @cdm_database_schema.ex6_month_end
ORDER BY span_id;
