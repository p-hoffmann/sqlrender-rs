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

-- Text for upper and lower compared with ASCII literals: one row per character any Unicode case
-- mapping or folding (simple or full) takes to ASCII (dotless i, long s, dotted capital I, KELVIN
-- SIGN, sharp s and its capital, the Latin ligatures), compatibility characters NFKC takes to
-- ASCII (fullwidth, Roman numeral, circled and superscript digits, no-break space), others whose
-- mapping is special (ŉ, ǰ, sigma, title-case digraphs, ANGSTROM and OHM SIGN), characters past
-- U+FFFF, ASCII words, empty and NULL. A column table, as the CDM's; cm_row holds the same rows
-- in a table made by a plain CREATE TABLE.
CREATE COLUMN TABLE cm (id INTEGER, s NVARCHAR(20));
INSERT INTO cm VALUES (1, 'ı');
INSERT INTO cm VALUES (2, 'ſ');
INSERT INTO cm VALUES (3, 'İ');
INSERT INTO cm VALUES (4, 'K');
INSERT INTO cm VALUES (5, 'ß');
INSERT INTO cm VALUES (6, 'ẞ');
INSERT INTO cm VALUES (7, 'ﬀ');
INSERT INTO cm VALUES (8, 'ﬁ');
INSERT INTO cm VALUES (9, 'ﬂ');
INSERT INTO cm VALUES (10, 'ﬃ');
INSERT INTO cm VALUES (11, 'ﬄ');
INSERT INTO cm VALUES (12, 'ﬅ');
INSERT INTO cm VALUES (13, 'ﬆ');
INSERT INTO cm VALUES (14, 'ŉ');
INSERT INTO cm VALUES (15, 'ǰ');
INSERT INTO cm VALUES (16, 'ａ');
INSERT INTO cm VALUES (17, 'Ａ');
INSERT INTO cm VALUES (18, 'Ⅰ');
INSERT INTO cm VALUES (19, 'ⅰ');
INSERT INTO cm VALUES (20, '①');
INSERT INTO cm VALUES (21, '¹');
INSERT INTO cm VALUES (22, ' ');
INSERT INTO cm VALUES (23, 'Å');
INSERT INTO cm VALUES (24, 'Ω');
INSERT INTO cm VALUES (25, 'ς');
INSERT INTO cm VALUES (26, 'Σ');
INSERT INTO cm VALUES (27, '𐐨');
INSERT INTO cm VALUES (28, '𐐀');
INSERT INTO cm VALUES (29, 'a😀b');
INSERT INTO cm VALUES (30, 'ÿ');
INSERT INTO cm VALUES (31, 'µ');
INSERT INTO cm VALUES (32, 'ǅ');
INSERT INTO cm VALUES (33, 'i');
INSERT INTO cm VALUES (34, 'I');
INSERT INTO cm VALUES (35, 's');
INSERT INTO cm VALUES (36, 'k');
INSERT INTO cm VALUES (37, 'ss');
INSERT INTO cm VALUES (38, 'ff');
INSERT INTO cm VALUES (39, 'st');
INSERT INTO cm VALUES (40, 'fi');
INSERT INTO cm VALUES (41, 'apple');
INSERT INTO cm VALUES (42, 'APPLE');
INSERT INTO cm VALUES (43, '');
INSERT INTO cm VALUES (44, NULL);
INSERT INTO cm VALUES (45, 'straße');
INSERT INTO cm VALUES (46, 'Kelvin');
INSERT INTO cm VALUES (47, 'İstanbul');
INSERT INTO cm VALUES (48, 'ıi');
INSERT INTO cm VALUES (49, 'ﬁx');
INSERT INTO cm VALUES (50, 'Kelvin');
INSERT INTO cm VALUES (51, 'ſugar');
INSERT INTO cm VALUES (52, 'é');
INSERT INTO cm VALUES (53, 'ΑΣ');
INSERT INTO cm VALUES (54, 'a b');
INSERT INTO cm VALUES (55, ' ');
INSERT INTO cm VALUES (56, '1');
INSERT INTO cm VALUES (57, 'ǈ');
INSERT INTO cm VALUES (58, 'ﬓ');
INSERT INTO cm VALUES (59, 'Ǳ');
INSERT INTO cm VALUES (60, 'ǲ');

CREATE TABLE cm_row (id INTEGER, s NVARCHAR(20));
INSERT INTO cm_row VALUES (1, 'ı');
INSERT INTO cm_row VALUES (2, 'ſ');
INSERT INTO cm_row VALUES (3, 'İ');
INSERT INTO cm_row VALUES (4, 'K');
INSERT INTO cm_row VALUES (5, 'ß');
INSERT INTO cm_row VALUES (6, 'ẞ');
INSERT INTO cm_row VALUES (7, 'ﬀ');
INSERT INTO cm_row VALUES (8, 'ﬁ');
INSERT INTO cm_row VALUES (9, 'ﬂ');
INSERT INTO cm_row VALUES (10, 'ﬃ');
INSERT INTO cm_row VALUES (11, 'ﬄ');
INSERT INTO cm_row VALUES (12, 'ﬅ');
INSERT INTO cm_row VALUES (13, 'ﬆ');
INSERT INTO cm_row VALUES (14, 'ŉ');
INSERT INTO cm_row VALUES (15, 'ǰ');
INSERT INTO cm_row VALUES (16, 'ａ');
INSERT INTO cm_row VALUES (17, 'Ａ');
INSERT INTO cm_row VALUES (18, 'Ⅰ');
INSERT INTO cm_row VALUES (19, 'ⅰ');
INSERT INTO cm_row VALUES (20, '①');
INSERT INTO cm_row VALUES (21, '¹');
INSERT INTO cm_row VALUES (22, ' ');
INSERT INTO cm_row VALUES (23, 'Å');
INSERT INTO cm_row VALUES (24, 'Ω');
INSERT INTO cm_row VALUES (25, 'ς');
INSERT INTO cm_row VALUES (26, 'Σ');
INSERT INTO cm_row VALUES (27, '𐐨');
INSERT INTO cm_row VALUES (28, '𐐀');
INSERT INTO cm_row VALUES (29, 'a😀b');
INSERT INTO cm_row VALUES (30, 'ÿ');
INSERT INTO cm_row VALUES (31, 'µ');
INSERT INTO cm_row VALUES (32, 'ǅ');
INSERT INTO cm_row VALUES (33, 'i');
INSERT INTO cm_row VALUES (34, 'I');
INSERT INTO cm_row VALUES (35, 's');
INSERT INTO cm_row VALUES (36, 'k');
INSERT INTO cm_row VALUES (37, 'ss');
INSERT INTO cm_row VALUES (38, 'ff');
INSERT INTO cm_row VALUES (39, 'st');
INSERT INTO cm_row VALUES (40, 'fi');
INSERT INTO cm_row VALUES (41, 'apple');
INSERT INTO cm_row VALUES (42, 'APPLE');
INSERT INTO cm_row VALUES (43, '');
INSERT INTO cm_row VALUES (44, NULL);
INSERT INTO cm_row VALUES (45, 'straße');
INSERT INTO cm_row VALUES (46, 'Kelvin');
INSERT INTO cm_row VALUES (47, 'İstanbul');
INSERT INTO cm_row VALUES (48, 'ıi');
INSERT INTO cm_row VALUES (49, 'ﬁx');
INSERT INTO cm_row VALUES (50, 'Kelvin');
INSERT INTO cm_row VALUES (51, 'ſugar');
INSERT INTO cm_row VALUES (52, 'é');
INSERT INTO cm_row VALUES (53, 'ΑΣ');
INSERT INTO cm_row VALUES (54, 'a b');
INSERT INTO cm_row VALUES (55, ' ');
INSERT INTO cm_row VALUES (56, '1');
INSERT INTO cm_row VALUES (57, 'ǈ');
INSERT INTO cm_row VALUES (58, 'ﬓ');
INSERT INTO cm_row VALUES (59, 'Ǳ');
INSERT INTO cm_row VALUES (60, 'ǲ');

-- Text read as integers (CAST of text to INTEGER, BIGINT, SMALLINT; WebAPI's report SQL): ids 1
-- to 8 canonical integer text (an optional '-', digits without a leading zero) within INTEGER,
-- plain ASCII; from 9 on, text DuckDB also reads as an integer but HANA must refuse.
CREATE TABLE numtext (id INTEGER, s NVARCHAR(30));
INSERT INTO numtext VALUES (1, '0');
INSERT INTO numtext VALUES (2, '1');
INSERT INTO numtext VALUES (3, '2');
INSERT INTO numtext VALUES (4, '-12');
INSERT INTO numtext VALUES (5, '2147483647');
INSERT INTO numtext VALUES (6, '-2147483648');
INSERT INTO numtext VALUES (7, NULL);
INSERT INTO numtext VALUES (8, '32767');
INSERT INTO numtext VALUES (9, ' 12');
INSERT INTO numtext VALUES (10, '+12');
INSERT INTO numtext VALUES (11, '012');
INSERT INTO numtext VALUES (12, '1.5');
INSERT INTO numtext VALUES (13, '-0');
INSERT INTO numtext VALUES (14, '1e2');
INSERT INTO numtext VALUES (15, '9223372036854775807');
