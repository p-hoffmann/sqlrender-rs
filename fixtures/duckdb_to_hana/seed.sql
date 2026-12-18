-- The probe tables (tests/exec_duckdb_to_hana.rs), run unchanged on DuckDB (schema h.probe)
-- and on HANA (schema PROBE): one statement per line group, each ending in `;`, single-row
-- INSERTs only (HANA has no multi-row VALUES). Unquoted names are upper case on HANA.
-- Synthetic values only.

CREATE TABLE nums (id INTEGER, i INTEGER, b BIGINT, d DECIMAL(10,2), f DOUBLE, flag BOOLEAN);
INSERT INTO nums VALUES (1, 7, 10000000000, 1.50, 0.1, TRUE);
INSERT INTO nums VALUES (2, 2, -5, -2.25, 2.5, FALSE);
INSERT INTO nums VALUES (3, NULL, NULL, NULL, NULL, NULL);
INSERT INTO nums VALUES (4, 7, 3, 0.00, 3.0, TRUE);
INSERT INTO nums VALUES (5, -3, 0, 100.10, -1.25, FALSE);
INSERT INTO nums VALUES (6, 0, 5, 2.50, -2.5, TRUE);

CREATE TABLE texts (id INTEGER, s NVARCHAR(50), s2 NVARCHAR(50));
INSERT INTO texts VALUES (1, 'apple', 'Apple');
INSERT INTO texts VALUES (2, 'Äpfel', 'äpfel');
INSERT INTO texts VALUES (3, 'banana', 'BANANA');
INSERT INTO texts VALUES (4, NULL, 'x');
INSERT INTO texts VALUES (5, '', '');
INSERT INTO texts VALUES (6, 'Straße', 'STRASSE');
INSERT INTO texts VALUES (7, 'zebra ', 'zebra');
INSERT INTO texts VALUES (8, 'émile', 'Émile');
INSERT INTO texts VALUES (9, 'Zebra', 'zebra');
INSERT INTO texts VALUES (10, '日本', '日本');

CREATE TABLE persons (person_id INTEGER, name NVARCHAR(20), gender_concept_id INTEGER, year_of_birth INTEGER);
INSERT INTO persons VALUES (1, 'Ann', 8532, 1980);
INSERT INTO persons VALUES (2, 'Bob', 8507, 1975);
INSERT INTO persons VALUES (3, 'Cy', 8532, NULL);
INSERT INTO persons VALUES (4, 'Dee', NULL, 1990);

CREATE TABLE events (id INTEGER, person_id INTEGER, d DATE, ts TIMESTAMP);
INSERT INTO events VALUES (1, 1, DATE '2020-01-15', TIMESTAMP '2020-01-15 00:00:00');
INSERT INTO events VALUES (2, 1, DATE '2020-03-01', TIMESTAMP '2020-02-29 23:59:59.999999');
INSERT INTO events VALUES (3, 2, DATE '2019-12-31', TIMESTAMP '2020-01-01 10:30:00');
INSERT INTO events VALUES (4, 2, NULL, TIMESTAMP '2021-06-30 12:00:00.5');
INSERT INTO events VALUES (5, 3, DATE '2021-06-30', NULL);
INSERT INTO events VALUES (6, NULL, DATE '2020-01-15', TIMESTAMP '2020-01-15 00:00:00.000001');
INSERT INTO events VALUES (7, 1, DATE '2020-03-01', TIMESTAMP '2020-03-01 00:00:00');

CREATE TABLE empty_t (id INTEGER, v NVARCHAR(10));

CREATE TABLE "Mixed" ("Id" INTEGER, "Val" NVARCHAR(10));
INSERT INTO "Mixed" VALUES (1, 'a');
INSERT INTO "Mixed" VALUES (2, 'B');
