-- Known gap: SQL Server DATEDIFF(month) counts month boundaries crossed; the translation (SqlRender
-- parity) counts full elapsed months on PostgreSQL, DuckDB and SQLite, and is Oracle's fractional
-- MONTHS_BETWEEN on Oracle. Expected values below are the SQL Server answers.
DROP TABLE IF EXISTS @cdm_database_schema.ex5_span;

CREATE TABLE @cdm_database_schema.ex5_span (
  span_id INT,
  start_date DATE,
  end_date DATE
);

INSERT INTO @cdm_database_schema.ex5_span (span_id, start_date, end_date)
VALUES (1, '2012-01-31', '2012-02-01'),
       (2, '2018-12-31', '2020-01-01');

SELECT span_id, DATEDIFF(month, start_date, end_date) AS months_diff
FROM @cdm_database_schema.ex5_span
ORDER BY span_id;
