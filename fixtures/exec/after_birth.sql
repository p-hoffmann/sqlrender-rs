-- DataQualityDashboard's PLAUSIBLE_AFTER_BIRTH predicate (field_plausible_after_birth.sql): the
-- birth date is birth_datetime or else built from year/month/day of birth, through a
-- two-argument COALESCE nested in a comparison and in a CAST.
DROP TABLE IF EXISTS @cdm_database_schema.ex_ab_person;
DROP TABLE IF EXISTS @cdm_database_schema.ex_ab_event;

CREATE TABLE @cdm_database_schema.ex_ab_person (
  person_id INT,
  year_of_birth INT,
  month_of_birth INT,
  day_of_birth INT,
  birth_datetime DATETIME
);

INSERT INTO @cdm_database_schema.ex_ab_person
  (person_id, year_of_birth, month_of_birth, day_of_birth, birth_datetime)
VALUES (1, 1980, 5, 15, NULL),
       (2, 1990, NULL, NULL, NULL),
       (3, 2000, 12, NULL, NULL);

CREATE TABLE @cdm_database_schema.ex_ab_event (
  event_id INT,
  person_id INT,
  event_date DATE
);

INSERT INTO @cdm_database_schema.ex_ab_event (event_id, person_id, event_date)
VALUES (1, 1, '1980-05-14'),
       (2, 1, '1980-05-15'),
       (3, 2, '1989-12-31'),
       (4, 2, '1990-01-01'),
       (5, 3, '2000-11-30'),
       (6, 3, '2000-12-01'),
       (7, 3, NULL);

SELECT e.event_id, e.person_id
FROM @cdm_database_schema.ex_ab_event e
JOIN @cdm_database_schema.ex_ab_person p
  ON e.person_id = p.person_id
WHERE e.event_date IS NOT NULL AND
  e.event_date < COALESCE(
    CAST(p.birth_datetime AS DATE),
    CAST(CONCAT(
      p.year_of_birth,
      COALESCE(RIGHT('0' + CAST(p.month_of_birth AS VARCHAR), 2), '01'),
      COALESCE(RIGHT('0' + CAST(p.day_of_birth AS VARCHAR), 2), '01')
    ) AS DATE)
  )
ORDER BY e.event_id;
