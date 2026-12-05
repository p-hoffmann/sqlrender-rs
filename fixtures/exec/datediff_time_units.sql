-- DATEDIFF(hour | minute | second) and their abbreviations, on DATETIME and DATE values. SQL
-- Server counts the part's boundaries crossed between start and end: 10:59 to 11:01 is 1 hour,
-- 10:00:59.900 to 10:01:00.100 is 1 minute and 1 second, and fractional seconds never count.
-- Rows: a crossing under one unit (1), gaps over 24 hours (2, 7), negative gaps (3, 8, 9),
-- fractional seconds (4, 5, 6, 9, 10), and NULLs (11). Expected values below are the SQL
-- Server answers. SqlRender main's Oracle rule (EXTRACT(HOUR FROM (e - s))) reads one field of
-- the interval and gives 6 for row 2; the translation uses develop's fix (PR #414) instead.
DROP TABLE IF EXISTS @cdm_database_schema.ex7_time_span;

CREATE TABLE @cdm_database_schema.ex7_time_span (
  span_id INT,
  start_dt DATETIME,
  end_dt DATETIME,
  start_date DATE,
  end_date DATE
);

INSERT INTO @cdm_database_schema.ex7_time_span (span_id, start_dt, end_dt, start_date, end_date)
VALUES (1, '2020-01-01 10:59:00', '2020-01-01 11:01:00', '2020-01-01', '2020-01-01'),
       (2, '2020-01-01 00:00:00', '2020-01-02 06:00:00', '2020-01-01', '2020-01-02'),
       (3, '2020-01-01 11:01:00', '2020-01-01 10:59:00', '2020-01-01', '2020-01-01'),
       (4, '2020-01-01 10:00:59.900', '2020-01-01 10:01:00.100', '2020-01-01', '2020-01-01'),
       (5, '2020-01-01 10:00:00.500', '2020-01-01 10:00:00.900', '2020-01-01', '2020-01-01'),
       (6, '2020-01-01 23:59:59.500', '2020-01-02 00:00:00', '2020-01-01', '2020-01-02'),
       (7, '2019-12-31 23:30:00', '2020-03-01 00:15:00', '2019-12-31', '2020-03-01'),
       (8, '2020-01-03 06:00:00', '2020-01-01 07:30:45.250', '2020-01-03', '2020-01-01'),
       (9, '2020-01-01 10:30:00.700', '2020-01-01 10:30:00.200', '2020-03-01', '2020-02-28'),
       (10, '2020-01-01 00:00:00', '2020-01-01 00:59:59.997', '2020-01-01', '2020-01-01'),
       (11, NULL, '2020-01-01 00:00:00', '2020-01-01', NULL);

SELECT span_id,
       DATEDIFF(hour, start_dt, end_dt) AS hours,
       DATEDIFF(minute, start_dt, end_dt) AS minutes,
       DATEDIFF(second, start_dt, end_dt) AS seconds,
       DATEDIFF(hh, start_dt, end_dt) AS hours_hh,
       DATEDIFF(mi, start_dt, end_dt) AS minutes_mi,
       DATEDIFF(s, start_dt, end_dt) AS seconds_s,
       DATEDIFF(hour, start_date, end_date) AS date_hours,
       DATEDIFF(n, start_date, end_date) AS date_minutes_n,
       DATEDIFF(ss, start_date, end_date) AS date_seconds_ss
FROM @cdm_database_schema.ex7_time_span
ORDER BY span_id;
