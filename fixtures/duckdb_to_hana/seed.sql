-- The probe tables (tests/exec_duckdb_to_hana.rs), run on DuckDB (schema h.probe) and on HANA
-- (schema PROBE): one statement per line group, each ending in `;`, single-row INSERTs only
-- (HANA has no multi-row VALUES). Unquoted names are upper case on HANA. Written for HANA; DuckDB
-- reads HANA's own types as its nearest (`duckdb_spelling`: TINYINT as UTINYINT, SECONDDATE as
-- TIMESTAMP_S, SMALLDECIMAL as DECIMAL(16,6), CREATE COLUMN TABLE as CREATE TABLE).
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
INSERT INTO texts VALUES (11, 'a😀b', 'İ');
INSERT INTO texts VALUES (12, 'éte', 'ÉTE');
-- Text that UTF-8 (DuckDB, code points) and CESU-8/UTF-16 (HANA) may order differently:
-- U+E000 to U+FFFF against characters past U+FFFF.
INSERT INTO texts VALUES (13, '～', '😀');
INSERT INTO texts VALUES (14, '😀', '～');
INSERT INTO texts VALUES (15, 'z', '𐀀z');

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

CREATE TABLE wide (id INTEGER, a NVARCHAR(5000), b NVARCHAR(5000));
INSERT INTO wide VALUES (1, 'abc', 'def');

CREATE TABLE decs (id INTEGER, x DECIMAL(38,20));
INSERT INTO decs VALUES (1, 1.23456789012345678901);
INSERT INTO decs VALUES (2, 0.10000000000000000001);
INSERT INTO decs VALUES (3, 0.33333333333333333333);
INSERT INTO decs VALUES (4, -3.14159265358979323846);
INSERT INTO decs VALUES (5, 123456789012345678.9);
INSERT INTO decs VALUES (6, 9007199254740993.00000000000000000001);
INSERT INTO decs VALUES (7, NULL);

CREATE TABLE old_dates (id INTEGER, d DATE);
INSERT INTO old_dates VALUES (1, DATE '0999-12-31');
INSERT INTO old_dates VALUES (2, DATE '0001-01-01');
INSERT INTO old_dates VALUES (3, DATE '2020-01-15');
INSERT INTO old_dates VALUES (4, NULL);

-- One column of each HANA type the translation classes and the seed has nowhere else, with
-- boundary values: TINYINT (unsigned on HANA), SMALLINT, REAL (two, non-dyadic values and one past
-- 2^24), SMALLDECIMAL, VARCHAR (beside NVARCHAR), TIME, SECONDDATE. Ids 4 and 6 tie in ti and t.
CREATE COLUMN TABLE types (id INTEGER, ti TINYINT, si SMALLINT, r REAL, r2 REAL, sd SMALLDECIMAL, vc VARCHAR(20), nvc NVARCHAR(20), t TIME, sdt SECONDDATE);
INSERT INTO types VALUES (1, 0, -32768, 0.1, 0.1, 1.5, 'apple', 'apple', '00:00:00', '1900-03-01 08:00:00');
INSERT INTO types VALUES (2, 255, 32767, -2.5, 3.0, -2.25, 'Banana', 'banana', '23:59:59', '2020-01-15 10:30:00');
INSERT INTO types VALUES (3, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL);
INSERT INTO types VALUES (4, 7, -5, 3.0, -2.5, 0, '', '', '10:30:00', '2020-01-15 00:00:00');
INSERT INTO types VALUES (5, 200, 0, 16777217, 0.3, 123.456, 'zebra ', 'zebra', '09:05:01', '1999-12-31 23:59:59');
INSERT INTO types VALUES (6, 7, 3, 0.3, NULL, 0.5, 'a~b', 'A~B', '10:30:00', '2020-01-15 10:30:00');

-- Zeros in a DOUBLE column, and the operands that make -0.0 of them on DuckDB. No row holds
-- -0.0: -CAST(0 AS DOUBLE) is 0.0 on HANA (-0.0 on DuckDB).
CREATE TABLE zeros (id INTEGER, f DOUBLE);
INSERT INTO zeros VALUES (1, CAST(0 AS DOUBLE));
INSERT INTO zeros VALUES (2, CAST(0 AS DOUBLE));
INSERT INTO zeros VALUES (3, NULL);
INSERT INTO zeros VALUES (4, CAST(1 AS DOUBLE));
INSERT INTO zeros VALUES (5, CAST(-2 AS DOUBLE));

-- Text for regexp_matches / LIKE_REGEXPR: ASCII in both cases, non-ASCII, characters past U+FFFF
-- next to ASCII, U+212A KELVIN SIGN and U+017F LONG S (RE2 folds k and s to them with 'i'),
-- dotted capital I and dotless i (no ASCII i), sharp s, a newline before 'diab', the corpus's injection-shaped text, empty and NULL.
CREATE TABLE rx (id INTEGER, s NVARCHAR(50));
INSERT INTO rx VALUES (1, 'diabetes');
INSERT INTO rx VALUES (2, 'DIABETES type 2');
INSERT INTO rx VALUES (3, 'Diabète');
INSERT INTO rx VALUES (4, NULL);
INSERT INTO rx VALUES (5, '');
INSERT INTO rx VALUES (6, 'Kelvin');
INSERT INTO rx VALUES (7, 'ſugar');
INSERT INTO rx VALUES (8, 'a😀b');
INSERT INTO rx VALUES (9, 'x'' OR ''1''=''1');
INSERT INTO rx VALUES (10, '日本 diab');
INSERT INTO rx VALUES (11, 'İstanbul');
INSERT INTO rx VALUES (12, 'Straße');
INSERT INTO rx VALUES (13, 'abc123');
INSERT INTO rx VALUES (14, '𐀀diab😀');
INSERT INTO rx VALUES (15, 'a.b');
INSERT INTO rx VALUES (16, 'SKY sugar');
INSERT INTO rx VALUES (17, 'Ice');
INSERT INTO rx VALUES (18, 'ab12');
INSERT INTO rx VALUES (19, 'dıab');
INSERT INTO rx VALUES (20, 'DİAB');
INSERT INTO rx VALUES (21, 'x
diab');
