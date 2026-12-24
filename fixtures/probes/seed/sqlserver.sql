-- The probe tables in SQL Server's types (schema probe), the rows of hana.sql: each HANA type as
-- SQL Server's (NVARCHAR(n) as NVARCHAR(n), NVARCHAR(5000) as NVARCHAR(MAX), DECIMAL(p,s) as
-- DECIMAL(p,s), DOUBLE as FLOAT, BOOLEAN as BIT, TIMESTAMP as DATETIME2(6)), every string literal
-- N'…' (an NVARCHAR: a literal without N is code-page text), dates and timestamps as CASTs of
-- text (T-SQL has no DATE '…' literal). The database's collation is SQL_Latin1_General_CP1_CI_AS
-- (the executor creates it so).
-- The table types (HANA's unsigned TINYINT, SMALLDECIMAL and SECONDDATE beside SMALLINT, REAL,
-- TIME and VARCHAR(n) columns) is left out and listed under [skip_tables] sqlserver in pairs.toml:
-- the facts leave its column types unverified on SQL Server (they decline).
-- One statement per line group, each ending in `;`. Synthetic values only.

CREATE TABLE probe.nums (id INT, i INT, b BIGINT, d DECIMAL(10,2), f FLOAT, flag BIT);
INSERT INTO probe.nums VALUES (1, 7, 10000000000, 1.50, 0.1, 1);
INSERT INTO probe.nums VALUES (2, 2, -5, -2.25, 2.5, 0);
INSERT INTO probe.nums VALUES (3, NULL, NULL, NULL, NULL, NULL);
INSERT INTO probe.nums VALUES (4, 7, 3, 0.00, 3.0, 1);
INSERT INTO probe.nums VALUES (5, -3, 0, 100.10, -1.25, 0);
INSERT INTO probe.nums VALUES (6, 0, 5, 2.50, -2.5, 1);

CREATE TABLE probe.texts (id INT, s NVARCHAR(50), s2 NVARCHAR(50));
INSERT INTO probe.texts VALUES (1, N'apple', N'Apple');
INSERT INTO probe.texts VALUES (2, N'Äpfel', N'äpfel');
INSERT INTO probe.texts VALUES (3, N'banana', N'BANANA');
INSERT INTO probe.texts VALUES (4, NULL, N'x');
INSERT INTO probe.texts VALUES (5, N'', N'');
INSERT INTO probe.texts VALUES (6, N'Straße', N'STRASSE');
INSERT INTO probe.texts VALUES (7, N'zebra ', N'zebra');
INSERT INTO probe.texts VALUES (8, N'émile', N'Émile');
INSERT INTO probe.texts VALUES (9, N'Zebra', N'zebra');
INSERT INTO probe.texts VALUES (10, N'日本', N'日本');
INSERT INTO probe.texts VALUES (11, N'a😀b', N'İ');
INSERT INTO probe.texts VALUES (12, N'éte', N'ÉTE');
-- Text that UTF-8 (DuckDB, code points) and CESU-8/UTF-16 (HANA) may order differently:
-- U+E000 to U+FFFF against characters past U+FFFF.
INSERT INTO probe.texts VALUES (13, N'～', N'😀');
INSERT INTO probe.texts VALUES (14, N'😀', N'～');
INSERT INTO probe.texts VALUES (15, N'z', N'𐀀z');

CREATE TABLE probe.persons (person_id INT, name NVARCHAR(20), gender_concept_id INT, year_of_birth INT);
INSERT INTO probe.persons VALUES (1, N'Ann', 8532, 1980);
INSERT INTO probe.persons VALUES (2, N'Bob', 8507, 1975);
INSERT INTO probe.persons VALUES (3, N'Cy', 8532, NULL);
INSERT INTO probe.persons VALUES (4, N'Dee', NULL, 1990);

CREATE TABLE probe.events (id INT, person_id INT, d DATE, ts DATETIME2(6));
INSERT INTO probe.events VALUES (1, 1, CAST(N'2020-01-15' AS DATE), CAST(N'2020-01-15 00:00:00' AS DATETIME2(6)));
INSERT INTO probe.events VALUES (2, 1, CAST(N'2020-03-01' AS DATE), CAST(N'2020-02-29 23:59:59.999999' AS DATETIME2(6)));
INSERT INTO probe.events VALUES (3, 2, CAST(N'2019-12-31' AS DATE), CAST(N'2020-01-01 10:30:00' AS DATETIME2(6)));
INSERT INTO probe.events VALUES (4, 2, NULL, CAST(N'2021-06-30 12:00:00.5' AS DATETIME2(6)));
INSERT INTO probe.events VALUES (5, 3, CAST(N'2021-06-30' AS DATE), NULL);
INSERT INTO probe.events VALUES (6, NULL, CAST(N'2020-01-15' AS DATE), CAST(N'2020-01-15 00:00:00.000001' AS DATETIME2(6)));
INSERT INTO probe.events VALUES (7, 1, CAST(N'2020-03-01' AS DATE), CAST(N'2020-03-01 00:00:00' AS DATETIME2(6)));

CREATE TABLE probe.empty_t (id INT, v NVARCHAR(10));

CREATE TABLE probe.[Mixed] ([Id] INT, [Val] NVARCHAR(10));
INSERT INTO probe.[Mixed] VALUES (1, N'a');
INSERT INTO probe.[Mixed] VALUES (2, N'B');

CREATE TABLE probe.wide (id INT, a NVARCHAR(MAX), b NVARCHAR(MAX));
INSERT INTO probe.wide VALUES (1, N'abc', N'def');

CREATE TABLE probe.decs (id INT, x DECIMAL(38,20));
INSERT INTO probe.decs VALUES (1, 1.23456789012345678901);
INSERT INTO probe.decs VALUES (2, 0.10000000000000000001);
INSERT INTO probe.decs VALUES (3, 0.33333333333333333333);
INSERT INTO probe.decs VALUES (4, -3.14159265358979323846);
INSERT INTO probe.decs VALUES (5, 123456789012345678.9);
INSERT INTO probe.decs VALUES (6, 9007199254740993.00000000000000000001);
INSERT INTO probe.decs VALUES (7, NULL);

CREATE TABLE probe.old_dates (id INT, d DATE);
INSERT INTO probe.old_dates VALUES (1, CAST(N'0999-12-31' AS DATE));
INSERT INTO probe.old_dates VALUES (2, CAST(N'0001-01-01' AS DATE));
INSERT INTO probe.old_dates VALUES (3, CAST(N'2020-01-15' AS DATE));
INSERT INTO probe.old_dates VALUES (4, NULL);

-- Zeros in a DOUBLE column, and the operands that make -0.0 of them on DuckDB. No row holds
-- -0.0: -CAST(0 AS DOUBLE) is 0.0 on HANA (-0.0 on DuckDB).
CREATE TABLE probe.zeros (id INT, f FLOAT);
INSERT INTO probe.zeros VALUES (1, CAST(0 AS FLOAT));
INSERT INTO probe.zeros VALUES (2, CAST(0 AS FLOAT));
INSERT INTO probe.zeros VALUES (3, NULL);
INSERT INTO probe.zeros VALUES (4, CAST(1 AS FLOAT));
INSERT INTO probe.zeros VALUES (5, CAST(-2 AS FLOAT));

-- Text for regexp_matches / LIKE_REGEXPR: ASCII in both cases, non-ASCII, characters past U+FFFF
-- next to ASCII, U+212A KELVIN SIGN and U+017F LONG S (RE2 folds k and s to them with 'i'),
-- dotted capital I and dotless i (no ASCII i), sharp s, a newline before 'diab', the corpus's injection-shaped text, empty and NULL.
CREATE TABLE probe.rx (id INT, s NVARCHAR(50));
INSERT INTO probe.rx VALUES (1, N'diabetes');
INSERT INTO probe.rx VALUES (2, N'DIABETES type 2');
INSERT INTO probe.rx VALUES (3, N'Diabète');
INSERT INTO probe.rx VALUES (4, NULL);
INSERT INTO probe.rx VALUES (5, N'');
INSERT INTO probe.rx VALUES (6, N'Kelvin');
INSERT INTO probe.rx VALUES (7, N'ſugar');
INSERT INTO probe.rx VALUES (8, N'a😀b');
INSERT INTO probe.rx VALUES (9, N'x'' OR ''1''=''1');
INSERT INTO probe.rx VALUES (10, N'日本 diab');
INSERT INTO probe.rx VALUES (11, N'İstanbul');
INSERT INTO probe.rx VALUES (12, N'Straße');
INSERT INTO probe.rx VALUES (13, N'abc123');
INSERT INTO probe.rx VALUES (14, N'𐀀diab😀');
INSERT INTO probe.rx VALUES (15, N'a.b');
INSERT INTO probe.rx VALUES (16, N'SKY sugar');
INSERT INTO probe.rx VALUES (17, N'Ice');
INSERT INTO probe.rx VALUES (18, N'ab12');
INSERT INTO probe.rx VALUES (19, N'dıab');
INSERT INTO probe.rx VALUES (20, N'DİAB');
INSERT INTO probe.rx VALUES (21, N'x
diab');

-- Text for upper and lower compared with ASCII literals: one row per character any Unicode case
-- mapping or folding (simple or full) takes to ASCII (dotless i, long s, dotted capital I, KELVIN
-- SIGN, sharp s and its capital, the Latin ligatures), compatibility characters NFKC takes to
-- ASCII (fullwidth, Roman numeral, circled and superscript digits, no-break space), others whose
-- mapping is special (ŉ, ǰ, sigma, title-case digraphs, ANGSTROM and OHM SIGN), characters past
-- U+FFFF, ASCII words, empty and NULL. cm_row holds the same rows (on HANA cm is a column table,
-- cm_row a row table; SQL Server here has one kind).
CREATE TABLE probe.cm (id INT, s NVARCHAR(20));
INSERT INTO probe.cm VALUES (1, N'ı');
INSERT INTO probe.cm VALUES (2, N'ſ');
INSERT INTO probe.cm VALUES (3, N'İ');
INSERT INTO probe.cm VALUES (4, N'K');
INSERT INTO probe.cm VALUES (5, N'ß');
INSERT INTO probe.cm VALUES (6, N'ẞ');
INSERT INTO probe.cm VALUES (7, N'ﬀ');
INSERT INTO probe.cm VALUES (8, N'ﬁ');
INSERT INTO probe.cm VALUES (9, N'ﬂ');
INSERT INTO probe.cm VALUES (10, N'ﬃ');
INSERT INTO probe.cm VALUES (11, N'ﬄ');
INSERT INTO probe.cm VALUES (12, N'ﬅ');
INSERT INTO probe.cm VALUES (13, N'ﬆ');
INSERT INTO probe.cm VALUES (14, N'ŉ');
INSERT INTO probe.cm VALUES (15, N'ǰ');
INSERT INTO probe.cm VALUES (16, N'ａ');
INSERT INTO probe.cm VALUES (17, N'Ａ');
INSERT INTO probe.cm VALUES (18, N'Ⅰ');
INSERT INTO probe.cm VALUES (19, N'ⅰ');
INSERT INTO probe.cm VALUES (20, N'①');
INSERT INTO probe.cm VALUES (21, N'¹');
INSERT INTO probe.cm VALUES (22, N' ');
INSERT INTO probe.cm VALUES (23, N'Å');
INSERT INTO probe.cm VALUES (24, N'Ω');
INSERT INTO probe.cm VALUES (25, N'ς');
INSERT INTO probe.cm VALUES (26, N'Σ');
INSERT INTO probe.cm VALUES (27, N'𐐨');
INSERT INTO probe.cm VALUES (28, N'𐐀');
INSERT INTO probe.cm VALUES (29, N'a😀b');
INSERT INTO probe.cm VALUES (30, N'ÿ');
INSERT INTO probe.cm VALUES (31, N'µ');
INSERT INTO probe.cm VALUES (32, N'ǅ');
INSERT INTO probe.cm VALUES (33, N'i');
INSERT INTO probe.cm VALUES (34, N'I');
INSERT INTO probe.cm VALUES (35, N's');
INSERT INTO probe.cm VALUES (36, N'k');
INSERT INTO probe.cm VALUES (37, N'ss');
INSERT INTO probe.cm VALUES (38, N'ff');
INSERT INTO probe.cm VALUES (39, N'st');
INSERT INTO probe.cm VALUES (40, N'fi');
INSERT INTO probe.cm VALUES (41, N'apple');
INSERT INTO probe.cm VALUES (42, N'APPLE');
INSERT INTO probe.cm VALUES (43, N'');
INSERT INTO probe.cm VALUES (44, NULL);
INSERT INTO probe.cm VALUES (45, N'straße');
INSERT INTO probe.cm VALUES (46, N'Kelvin');
INSERT INTO probe.cm VALUES (47, N'İstanbul');
INSERT INTO probe.cm VALUES (48, N'ıi');
INSERT INTO probe.cm VALUES (49, N'ﬁx');
INSERT INTO probe.cm VALUES (50, N'Kelvin');
INSERT INTO probe.cm VALUES (51, N'ſugar');
INSERT INTO probe.cm VALUES (52, N'é');
INSERT INTO probe.cm VALUES (53, N'ΑΣ');
INSERT INTO probe.cm VALUES (54, N'a b');
INSERT INTO probe.cm VALUES (55, N' ');
INSERT INTO probe.cm VALUES (56, N'1');
INSERT INTO probe.cm VALUES (57, N'ǈ');
INSERT INTO probe.cm VALUES (58, N'ﬓ');
INSERT INTO probe.cm VALUES (59, N'Ǳ');
INSERT INTO probe.cm VALUES (60, N'ǲ');

CREATE TABLE probe.cm_row (id INT, s NVARCHAR(20));
INSERT INTO probe.cm_row VALUES (1, N'ı');
INSERT INTO probe.cm_row VALUES (2, N'ſ');
INSERT INTO probe.cm_row VALUES (3, N'İ');
INSERT INTO probe.cm_row VALUES (4, N'K');
INSERT INTO probe.cm_row VALUES (5, N'ß');
INSERT INTO probe.cm_row VALUES (6, N'ẞ');
INSERT INTO probe.cm_row VALUES (7, N'ﬀ');
INSERT INTO probe.cm_row VALUES (8, N'ﬁ');
INSERT INTO probe.cm_row VALUES (9, N'ﬂ');
INSERT INTO probe.cm_row VALUES (10, N'ﬃ');
INSERT INTO probe.cm_row VALUES (11, N'ﬄ');
INSERT INTO probe.cm_row VALUES (12, N'ﬅ');
INSERT INTO probe.cm_row VALUES (13, N'ﬆ');
INSERT INTO probe.cm_row VALUES (14, N'ŉ');
INSERT INTO probe.cm_row VALUES (15, N'ǰ');
INSERT INTO probe.cm_row VALUES (16, N'ａ');
INSERT INTO probe.cm_row VALUES (17, N'Ａ');
INSERT INTO probe.cm_row VALUES (18, N'Ⅰ');
INSERT INTO probe.cm_row VALUES (19, N'ⅰ');
INSERT INTO probe.cm_row VALUES (20, N'①');
INSERT INTO probe.cm_row VALUES (21, N'¹');
INSERT INTO probe.cm_row VALUES (22, N' ');
INSERT INTO probe.cm_row VALUES (23, N'Å');
INSERT INTO probe.cm_row VALUES (24, N'Ω');
INSERT INTO probe.cm_row VALUES (25, N'ς');
INSERT INTO probe.cm_row VALUES (26, N'Σ');
INSERT INTO probe.cm_row VALUES (27, N'𐐨');
INSERT INTO probe.cm_row VALUES (28, N'𐐀');
INSERT INTO probe.cm_row VALUES (29, N'a😀b');
INSERT INTO probe.cm_row VALUES (30, N'ÿ');
INSERT INTO probe.cm_row VALUES (31, N'µ');
INSERT INTO probe.cm_row VALUES (32, N'ǅ');
INSERT INTO probe.cm_row VALUES (33, N'i');
INSERT INTO probe.cm_row VALUES (34, N'I');
INSERT INTO probe.cm_row VALUES (35, N's');
INSERT INTO probe.cm_row VALUES (36, N'k');
INSERT INTO probe.cm_row VALUES (37, N'ss');
INSERT INTO probe.cm_row VALUES (38, N'ff');
INSERT INTO probe.cm_row VALUES (39, N'st');
INSERT INTO probe.cm_row VALUES (40, N'fi');
INSERT INTO probe.cm_row VALUES (41, N'apple');
INSERT INTO probe.cm_row VALUES (42, N'APPLE');
INSERT INTO probe.cm_row VALUES (43, N'');
INSERT INTO probe.cm_row VALUES (44, NULL);
INSERT INTO probe.cm_row VALUES (45, N'straße');
INSERT INTO probe.cm_row VALUES (46, N'Kelvin');
INSERT INTO probe.cm_row VALUES (47, N'İstanbul');
INSERT INTO probe.cm_row VALUES (48, N'ıi');
INSERT INTO probe.cm_row VALUES (49, N'ﬁx');
INSERT INTO probe.cm_row VALUES (50, N'Kelvin');
INSERT INTO probe.cm_row VALUES (51, N'ſugar');
INSERT INTO probe.cm_row VALUES (52, N'é');
INSERT INTO probe.cm_row VALUES (53, N'ΑΣ');
INSERT INTO probe.cm_row VALUES (54, N'a b');
INSERT INTO probe.cm_row VALUES (55, N' ');
INSERT INTO probe.cm_row VALUES (56, N'1');
INSERT INTO probe.cm_row VALUES (57, N'ǈ');
INSERT INTO probe.cm_row VALUES (58, N'ﬓ');
INSERT INTO probe.cm_row VALUES (59, N'Ǳ');
INSERT INTO probe.cm_row VALUES (60, N'ǲ');

-- Text read as integers (CAST of text to INTEGER, BIGINT, SMALLINT; WebAPI's report SQL): ids 1
-- to 8 canonical integer text (an optional '-', digits without a leading zero) within INTEGER,
-- plain ASCII; from 9 on, text DuckDB also reads as an integer but HANA must refuse.
CREATE TABLE probe.numtext (id INT, s NVARCHAR(30));
INSERT INTO probe.numtext VALUES (1, N'0');
INSERT INTO probe.numtext VALUES (2, N'1');
INSERT INTO probe.numtext VALUES (3, N'2');
INSERT INTO probe.numtext VALUES (4, N'-12');
INSERT INTO probe.numtext VALUES (5, N'2147483647');
INSERT INTO probe.numtext VALUES (6, N'-2147483648');
INSERT INTO probe.numtext VALUES (7, NULL);
INSERT INTO probe.numtext VALUES (8, N'32767');
INSERT INTO probe.numtext VALUES (9, N' 12');
INSERT INTO probe.numtext VALUES (10, N'+12');
INSERT INTO probe.numtext VALUES (11, N'012');
INSERT INTO probe.numtext VALUES (12, N'1.5');
INSERT INTO probe.numtext VALUES (13, N'-0');
INSERT INTO probe.numtext VALUES (14, N'1e2');
INSERT INTO probe.numtext VALUES (15, N'9223372036854775807');
