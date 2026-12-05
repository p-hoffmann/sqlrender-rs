-- NOTE: no visit starts on the last day of a month. DATEADD(month) is translated like SqlRender does,
-- which is ADD_MONTHS on Oracle: it maps a month's last day to the next month's last day
-- (2019-11-30 -> 2019-12-31), where SQL Server keeps the day (2019-12-30). That gap is pinned by
-- dateadd_month_end, which runs on every other target and is ignored on Oracle.
DROP TABLE IF EXISTS @cdm_database_schema.ex3_visit;

CREATE TABLE @cdm_database_schema.ex3_visit (
  visit_id INT,
  person_id INT,
  visit_start_date DATE,
  visit_end_date DATE
);

INSERT INTO @cdm_database_schema.ex3_visit (visit_id, person_id, visit_start_date, visit_end_date)
VALUES (1, 1, '2020-01-15', '2020-01-16'),
       (2, 1, '2020-02-10', '2020-02-10'),
       (3, 2, '2020-12-20', '2020-12-25'),
       (4, 2, '2021-03-01', '2021-02-28'),
       (5, 3, '2019-11-29', '2019-12-01');

IF OBJECT_ID('tempdb..#visit_win', 'U') IS NOT NULL DROP TABLE #visit_win;

SELECT person_id,
       visit_start_date,
       DATEADD(day, 30, visit_start_date) AS window_end,
       DATEADD(month, 1, visit_start_date) AS month_end
INTO #visit_win
FROM @cdm_database_schema.ex3_visit
WHERE visit_end_date >= visit_start_date;

IF OBJECT_ID('tempdb..#rollup', 'U') IS NOT NULL DROP TABLE #rollup;

SELECT person_id,
       COUNT(*) AS n_visits,
       MIN(window_end) AS first_window_end,
       MAX(month_end) AS last_month_end
INTO #rollup
FROM #visit_win
GROUP BY person_id;

IF OBJECT_ID('tempdb..#visit_win', 'U') IS NOT NULL DROP TABLE #visit_win;

SELECT person_id, n_visits, first_window_end, last_month_end
FROM #rollup
ORDER BY person_id;
