//! The generic walker of `Exact` mode: a statement of the source engine rebuilt node by node
//! where the pair's rules (`engine::rules::Pair`, derived from both engines' semantics and the
//! source's view of the target's columns) say both engines give the same result. Its first
//! pair is DuckDB SQL pushed down to SAP HANA (see [`crate::translate_duckdb_to_hana()`]),
//! which the rest of this documentation describes; HANA SQL to DuckDB runs the same walker by
//! that pair's rules, each engine reading its own tables (the catalog gives the source's types),
//! HANA's `?` numbered for its reader first (`params::protect`), and the parameters written as
//! the target reads them (`?`, or `$n` in order of appearance). A call is found by the
//! source's names for it, whether its reader gives a typed node or a plain function
//! (`calls.rs`), and a `CAST` to a type in the source's own spelling is read by the source's
//! type facts (`expr.rs` `engine_cast_type`).
//!
//! The statement is parsed by polyglot's DuckDB reader and rebuilt node by node; what is
//! rebuilt then goes through polyglot's DuckDB → HANA rewrites
//! (`polyglot_sql::dialects::duckdb_to_hana`, which own the HANA spelling of each call and
//! operator) and polyglot's HANA writer. Only what is on the allow-list below is rebuilt;
//! anything else is [`TranslateError::Unsupported`], never passed through, because the result
//! on HANA must be DuckDB's. This module owns what needs types or scopes: which operands a
//! construct takes, the type of what it returns, names, and the order of `NULL`s.
//!
//! ## Classes
//!
//! Every operand is an `engine::types::Operand`, labelled by its class
//! (`engine::label::Class`) in messages: a column's from its source type through the view, a
//! literal's from its kind, a call's from its result. Whether two operands compare, order,
//! group or mix in a `CASE`, `COALESCE` or `IN` alike on both engines is the pair's rule
//! (`engine::rules::Pair`), derived from the two engines' facts: what each engine does with
//! integers, decimals, floats, text, temporals, `BOOLEAN` and `NULL` is documented with the
//! facts, in `engine::semantics::hana` (HANA's types, text order, signed zero, temporals) and
//! `engine::semantics::duckdb` (DuckDB's types and what it sees of a HANA table).
//!
//! A predicate (a comparison, `LIKE`, `IN`, `EXISTS`, `IS NULL`, …) is a condition only:
//! `WHERE`, `ON`, `HAVING`, `WHEN` and `AND`, `OR`, `NOT` take predicates and nothing else.
//!
//! ## Allow-list
//!
//! - One `SELECT` [`DISTINCT`], with a `WITH` (not recursive) at the top: `FROM` with catalog
//!   tables, `WITH` names and subqueries with an alias (derived tables), a comma list, a chain
//!   of `CROSS`, `INNER`, `LEFT` and `FULL` joins, or a comma list of such chains (see
//!   "Joins"), `WHERE`,
//!   `GROUP BY`, `HAVING`, `ORDER BY`, `LIMIT n [OFFSET m]` (integer literals). An `ORDER BY`
//!   without `LIMIT` in a `WITH` query or derived table: see "Inner order". `IN` and `EXISTS`
//!   subqueries: no `ORDER BY` or `LIMIT`.
//! - `LIMIT` (other than `LIMIT 0`) only under an `ORDER BY` that leaves no choice of rows:
//!   one that holds every `GROUP BY` expression (no two rows are equal in it), or every output
//!   column (rows equal in it are equal), neither of a `DOUBLE` or `REAL` (-0.0 equals 0.0 but
//!   differs in bits). Otherwise rows equal in the order may be cut either way by either engine:
//!   unsupported, as is a `LIMIT` without `ORDER BY`. Unique keys of a table are not known.
//! - A derived table is read as a `WITH` query is (its computed columns aliased, the classes
//!   of its columns kept), in a scope of its own: DuckDB lets it read the tables to its left
//!   (a lateral join), and a name it does not find among its own tables is unsupported.
//! - Select items: `*`, `t.*`, columns and expressions of a known class other than a
//!   predicate or a decimal; an ASCII string literal, written `CAST('…' AS NVARCHAR(5000))`,
//!   and an integer literal, written `CAST(n AS INTEGER)` (DuckDB's `VARCHAR` and `INTEGER`;
//!   the cast keeps HANA from typing the literal by its length or value; only where the
//!   caller casts each output column to the source's type, `Pair::caller_casts_output`, so
//!   HANA → DuckDB declines it); not `NULL` or a decimal literal; at the top, a `CAST` to
//!   `DECIMAL` (see "Decimal output columns"). A `WITH` query names each computed item with
//!   an alias.
//! - Operands: columns; ASCII string literals (HANA reads a quoted literal as `VARCHAR`; no
//!   `N'…'`); integer literals within `INTEGER`; decimal literals
//!   of at most 18 digits; `DATE 'yyyy-mm-dd'`; `NULL`; parentheses; parameters `$n` of text and
//!   integer types (see "Parameters").
//! - `+`, `-`, `*` on integers (an integer result) or on `DOUBLE` and 32-bit integers (a
//!   `DOUBLE`); unary `-` on integers and numeric literals; `/` of an integer by an integer
//!   literal of at least 1 (a `DOUBLE`, both sides cast to `DOUBLE`), and of an integer, or an
//!   integral decimal literal times an integer, by another integer (see "Division"). HANA
//!   returns no -0.0: it
//!   gives 0.0 where DuckDB gives -0.0 (`-x`, `x * y` and `x / y` of a zero and a negative), so
//!   a `DOUBLE` is negated, multiplied (but by an integer literal of at least 1) or divided
//!   only where its result cannot be -0.0 on DuckDB.
//! - `=`, `<>`, `<`, `<=`, `>`, `>=`, `[NOT] BETWEEN`, `[NOT] IN (list | subquery)`,
//!   `[NOT] EXISTS (subquery)`, text `[NOT] LIKE` a literal pattern without `_` or `\` (no
//!   `ESCAPE`; `_` is one code point on DuckDB, maybe one UTF-16 unit on HANA; whether either
//!   engine reads `\` as a default escape is unverified),
//!   `IS [NOT] NULL` (not of a predicate), `regexp_matches` of text (see "Regular
//!   expressions"), `upper(s)` compared with upper-case ASCII constants and `lower(s)` of
//!   printable ASCII text (see "Case mapping"), `AND`, `OR`, `NOT`.
//! - Subqueries see the tables of the queries around them (correlation); a name that would
//!   resolve, on HANA, to a table of the subquery instead is unsupported.
//! - `CASE` (searched or simple) and `coalesce` whose results are of one class.
//! - `count(*)`, `count(x)`, `count(DISTINCT x)` (a `BIGINT`; the target's narrower integer
//!   where it fails past it, SQL Server's `INT`, so no computation on it translates:
//!   `Pair::narrower_result`); `min`, `max` of a comparable
//!   class other than text or `BOOLEAN` (HANA has no `MIN` or `MAX` of a `BOOLEAN`); `sum` of
//!   integers, written `CAST(SUM(x) AS BIGINT)` (DuckDB's `HUGEINT`; HANA fails beyond
//!   `BIGINT` where DuckDB does not); `avg` of 32-bit integers,
//!   written `(CAST(SUM(x) AS DOUBLE) / CAST(COUNT(x) AS DOUBLE))`, which is how DuckDB computes
//!   it (it averages `BIGINT` in `long double`, and sums floating point in an order of its own,
//!   so those are unsupported).
//! - Window functions: see "Windows".
//! - On text: `trim(s)` (spaces); `concat(…)` of text and integers (see "concat").
//! - On a DuckDB `DATE`: `year`, `month`, `day` (a `BIGINT`), `date_trunc('year' | 'month' |
//!   'day', d)` (see above),
//!   `date_diff('day' | 'month' | 'year', a, b)` (a `BIGINT`).
//! - `CAST` / `::` to `VARCHAR`: of text and of HANA temporal columns (already `VARCHAR` on
//!   DuckDB) no cast is written; of integers and a DuckDB `DATE` (short text)
//!   `NVARCHAR(5000)`; to `SMALLINT`, `INTEGER`, `BIGINT`
//!   from integers, and from text (see "Text to integer"); to `DOUBLE` from integers, `DOUBLE` and `REAL`; to `DATE` from a HANA
//!   `DATE`, `SECONDDATE` or `TIMESTAMP` column, a DuckDB `DATE` or a `'yyyy-mm-dd'` literal.
//!
//! Not on it, among others: `upper` as a value (DuckDB's `upper('ß')` is `'ẞ'`), `lower` of
//! other than printable ASCII,
//! `ILIKE`,
//! `length` and `substring` (characters outside the BMP may count differently), `||` and
//! `replace` (HANA's behaviour past 5000 characters is unverified; `concat` checks the
//! length), `current_date` (DuckDB's
//! is in the session's time zone), list, struct and map values, `regexp_*` other than
//! `regexp_matches`, `strftime`, `QUALIFY`, `USING SAMPLE`, table functions such as `read_csv`,
//! set operations, window functions other than those under "Windows", aggregates with `FILTER`
//! or `DISTINCT` (other than `count`), `?` and named parameters and parameters of other types
//! (see "Parameters"), `TIMESTAMP` literals (DuckDB does not bind a
//! HANA temporal column, `VARCHAR` text, against a `TIMESTAMP`: there is no DuckDB result to
//! equal).
//!
//! ## Joins
//!
//! DuckDB binds a comma looser than `JOIN`: `FROM a, b JOIN c ON …` is `a` crossed with
//! `b JOIN c`, and each comma item with the joins after it is one group, the groups crossed.
//! (DuckDB reads a table of an earlier group in an `ON` as a lateral reference; with
//! `a = {1, 2}`, `b = {1}`, `c = {1, 3}`, `FROM a, b FULL JOIN c ON b.y = c.z` gives four
//! rows, and `FROM a, b LEFT JOIN c ON a.x = c.z` fails: "Non-inner join on correlated
//! columns not supported".) The groups are written as one chain, each group after the first
//! from a `CROSS JOIN` (`FROM a CROSS JOIN b INNER JOIN c ON …`), which HANA evaluates left to
//! right: `(a × b) ⋈ c` equals `a × (b ⋈ c)` for an inner join and a left join on `b` and `c`
//! only (each row of `a × b` is matched or extended as the row of `b` is), so a join after a
//! comma is not `FULL` (`(a × b) FULL JOIN c` extends an unmatched `c` once, not once for each
//! row of `a`) and its `ON` reads only the tables of its own group (and of the queries
//! around). The pair's rule: `Pair::comma_groups_joins`, from the source's `comma_join`.
//!
//! `[INNER] JOIN … ON`, `LEFT [OUTER] JOIN … ON`, `FULL [OUTER] JOIN … ON` (written
//! `FULL OUTER JOIN`) and `CROSS JOIN`, the `ON` a condition under the class rules above. A
//! column of the side an outer join extends with `NULL`s keeps its class: `NULL` is of every
//! class. Not `USING` or `NATURAL` (their merged key columns change `*`), `RIGHT`, `SEMI`, `ANTI`,
//! `ASOF`, `POSITIONAL` or lateral joins. A `FULL JOIN` is not directly in an `IN` or `EXISTS`
//! subquery (DuckDB would decorrelate through it; one in a derived table or `WITH` query within
//! such a subquery is accepted) and has no subquery in its `ON`: whether DuckDB plans
//! those as written is unverified.
//!
//! ## Regular expressions
//!
//! `regexp_matches(s, pattern[, options])` (RE2, a match anywhere in `s`) is written
//! `s LIKE_REGEXPR pattern [FLAG 'i']` (HANA's PCRE, also a match anywhere), a predicate, for
//! text `s`, options `'c'` (the default, case-sensitive) or `'i'`, and a string literal
//! `pattern` in a subset both engines read alike (`portable_regex`): ASCII literal characters,
//! metacharacters escaped with `\`, `^`, `|`, groups, bracket expressions of letters, digits
//! and ranges within `a-z`, `A-Z` or `0-9`, and `*`, `+`, `?`, `{m[,[n]]}` after a character or
//! bracket expression (not a group), at most one of them unbounded (HANA's PCRE backtracks).
//! An ASCII-only pattern without `.` or a negated bracket expression matches only ASCII
//! characters, so text outside the BMP (one code point on DuckDB, two UTF-16 units on HANA)
//! cannot match differently. Not in it: `.` and negated bracket expressions (they match a
//! character outside the BMP whole on DuckDB, maybe a UTF-16 unit on HANA, and a newline
//! differently), `$` (HANA's also matches before a final newline, DuckDB's only at the end),
//! other escapes (`\d`, `\w`, `\b`, `\p{…}`, backreferences), lookaround, inline options, and
//! lazy (`*?`) and possessive (`*+`) quantifiers. With `'i'`, RE2 folds `k` and `s` also to
//! U+212A KELVIN SIGN and U+017F LATIN SMALL LETTER LONG S and no ASCII letter to anything
//! else (not `i` to U+0130 or U+0131); the probes check HANA does the same. A `NULL` `s` is
//! `NULL` on both. From HANA, `s [NOT] LIKE_REGEXPR pattern [FLAG 'i']` is read alike, with
//! no flag or `'i'` only: HANA's predicate has no `'c'`, and any other flag declines.
//!
//! ## Case mapping
//!
//! DuckDB maps case one code point at a time (utf8proc's simple mapping: `upper('ß')` is
//! `'ẞ'`, the ligatures stay); HANA maps UTF-16 text, and its mapping beyond ASCII is not
//! DuckDB's, so `upper` is never a value (select items, operands, `GROUP BY`, `ORDER BY`,
//! `LIKE`, `<`, …), and `lower` only of printable ASCII (below). `upper(s)` of text `s` is accepted in a comparison with a
//! constant only: `=` or `<>` against an ASCII string literal without a lower-case letter
//! (`a` to `z`) or `upper` of an ASCII string literal, either side, and `upper(s) [NOT] IN
//! (…)` of such constants, written as it is (HANA's `UPPER`). The constant has no lower-case
//! letter so that a case-insensitive match of `s` against it, should HANA evaluate the filter
//! as one, holds exactly where `upper(s)` equals it.
//!
//! `upper($n)` of a text parameter also counts as such a constant, in a comparison (`=`, `<>`)
//! or `IN` list with `upper` of other text, its value ASCII: it is then `upper` of an ASCII
//! text, as `upper('…')` is. `upper($n)` against anything else (a column, a bare parameter, a
//! literal with a lower-case letter) is unsupported, as is a bare text parameter compared with
//! `upper(s)` (`upper(s) = $1`): either may hold a lower-case letter.
//!
//! A statement with any `upper` takes ASCII values (or `NULL`) only for every one of its text
//! parameters ([`crate::ParamRule::ascii`], checked by [`crate::PushdownSql::admits`]), wherever they are: a
//! parameter reaches `upper` directly, inside an expression (`upper(coalesce($1, s))`), or
//! through a derived table or `WITH` column, which the translation does not trace. A column's
//! text is the seed's and the probes', a parameter's any text a caller binds, and characters
//! such as `ﬁ`, `ſ`, `İ` or `ẞ` may compare equal to an ASCII constant on one engine only
//! (DuckDB's `upper('ß')` is `'ẞ'`). A non-ASCII value is not admitted: the statement runs on
//! DuckDB.
//!
//! The result equals an ASCII text only where every character of `s` maps to ASCII, so the
//! two engines agree where they map the same characters to ASCII and the rest to anything but
//! ASCII. On DuckDB (checked over every code point) the non-ASCII characters `upper` maps to
//! ASCII are U+0131 (`I`) and U+017F (`S`). The probes (column table `cm` of
//! `fixtures/duckdb_to_hana/seed.sql`, a row table copy `cm_row`) check HANA maps those alike
//! and leaves non-ASCII every other character a Unicode case mapping or folding (simple or
//! full: `ß` to `SS`, the ligatures `ﬀ` … `ﬆ`, `ẞ` to `ss`) or NFKC (fullwidth letters, Roman
//! numerals, circled and superscript digits, no-break space) takes to ASCII, in each position
//! the comparison may take: `WHERE` (`=`, `<>`, `IN`, `NOT IN`, `NOT`, either side), `ON`,
//! `HAVING`, and a `CASE` in the select list, `ORDER BY`, `GROUP BY` and an aggregate's
//! argument. Characters past U+FFFF map to non-ASCII on both. A `NULL` `s` is `NULL` on
//! both. Text of a HANA temporal column is declined (HANA maps the value's own text).
//!
//! HANA → DuckDB reads HANA's `UPPER` and `LOWER` alike, by the pair's own overrides
//! (`hana-to-duckdb-upper-ascii-constant`, `hana-to-duckdb-lower`): the facts above are about
//! both engines' mappings of the same text, whichever is the source. There `lower` stays
//! declined (`hana-to-duckdb-lower`): DuckDB fails on no value a check builds (its `checks`),
//! so the checked `lower` below is DuckDB → HANA's only.
//!
//! `lower` of other than ASCII text differs. Observed on HANA Express (db-exec run 50822841778,
//! table `cm` made by a plain `CREATE TABLE`): `LOWER(s) IN (…)` in a `WHERE` matched U+0131
//! and U+017F as `i` and `s` and did not match U+0130 or KELVIN SIGN as `i` and `k`, the
//! reverse of DuckDB's `lower`; a select-list `CASE WHEN LOWER(s) = …` over the same rows
//! agreed with DuckDB. So `lower(s)` of text `s` is a value (of any use text has) only where
//! `s` is printable ASCII (`' '` to `'~'`), which both map alike (`A`–`Z` to `a`–`z`, the rest
//! as it is), and a HANA error elsewhere:
//!
//! ```sql
//! CASE WHEN s LIKE_REGEXPR '^[ -~]*\z' THEN LOWER(s)
//!   WHEN s IS NOT NULL THEN CAST(CAST(CONCAT('x', s) AS INTEGER) AS NVARCHAR(5000))
//! END
//! ```
//!
//! `NULL` stays `NULL`. The error is a cast of a text that is no number (`'x…'`, `[339]
//! invalid number`), of a value, so that HANA cannot fold it to a constant and fail every
//! statement. `\z` is the end of the text in PCRE (`$` would also match before a final
//! newline). Should HANA read `\z` otherwise, the pattern matches nothing and every non-`NULL`
//! `s` fails: a fallback to DuckDB, never a different value. The same check, the same error,
//! is the "Text order" key below. The pair's rule: `Pair::checked_lower`, from the
//! `hana-lower` override (`Condition::PrintableAsciiChecked`), both engines' `ascii_case` and
//! the target's `checks` and `end_of_text`.
//!
//! The check writes `s` four times. `lower` of a checked `lower` (directly, in parentheses)
//! reads printable ASCII or has failed: it is written `LOWER(…)` unchecked, so nested `lower`s
//! write their operand once. Through other calls, at most two checked `lower`s nest (16
//! copies); a third is unsupported.
//!
//! ## Parameters
//!
//! DuckDB's positional parameters `$1`, `$2`, … are accepted when the caller gives each one's
//! DuckDB type ([`crate::DuckDbParamType`]): `VARCHAR`, or `TINYINT`, `SMALLINT`, `INTEGER` or `BIGINT`. A
//! parameter of any other type (`HUGEINT`, the unsigned integers, `DOUBLE`, `DATE`, …), a `$n`
//! without a type, `?` (DuckDB numbers these by their place in the text, which the AST does not
//! keep) and a named parameter (`$name`) are unsupported.
//!
//! Each is written as a typed `?`: `CAST(? AS NVARCHAR(5000))` for `VARCHAR`, `CAST(? AS
//! INTEGER)` for the integers of up to 32 bits, `CAST(? AS BIGINT)` for `BIGINT`, so that its
//! HANA type does not depend on where it is (HANA would otherwise infer it from the context, or
//! fail to). It is then of the class of a column of that type (text; an integer of at most 32
//! bits, or a `BIGINT`), and every rule above applies to it as to such a column: text compares
//! with text and is never ordered (a parameter is no string literal, so not in `<`, `BETWEEN`
//! against text, nor as a `LIKE` or `regexp_matches` pattern); integers compute and compare as
//! integer columns do (DuckDB's overflow of a `TINYINT` or `SMALLINT` sum is an error, which
//! "Errors" accepts). A `NULL` value is a typed `NULL` on both engines: `x = $1` is unknown
//! (no row), `$1 IS NULL` true, `coalesce($1, x)` is `x`.
//!
//! Not as `LIMIT` or `OFFSET` (integer literals only), nor as a bare `GROUP BY` or `ORDER BY`
//! item, which DuckDB may read otherwise (a position).
//!
//! [`crate::PushdownSql::binds`] gives, for each `?` of the HANA statement in order, the parameter it
//! binds: a `$n` written twice, or copied by the translation (the argument of `avg`, the item an
//! `ORDER BY` alias names, a hoisted order), binds once per `?`.
//!
//! The values are not known when the statement is translated, so the translation says what they
//! must be ([`crate::PushdownSql::params`], checked by [`crate::PushdownSql::admits`]): of the parameter's
//! type, or `NULL`; a text of at most 5000 UTF-16 code units (it is an `NVARCHAR(5000)` on
//! HANA); and ASCII for a text parameter of a statement with `upper` (see "Case mapping"). A
//! caller MUST call [`crate::PushdownSql::admits`] with the values of every execution before it binds
//! them, binds them only where they are admitted, and runs that execution on DuckDB otherwise.
//!
//! ## Windows
//!
//! `f OVER ([PARTITION BY …] [ORDER BY …] [frame])`, partition keys of a class that groups
//! alike, the order written as any `ORDER BY` (see "Order"), for these `f`:
//!
//! - `count(*)`, `count(x)`, and `sum`, `avg`, `min`, `max` of the classes they take as plain
//!   aggregates, written as those are (`CAST(SUM(x) OVER (…) AS BIGINT)`, `avg` as the `DOUBLE`
//!   quotient of a windowed `SUM` and `COUNT`); not `count(DISTINCT …)`.
//! - `rank()` and `dense_rank()` with an `ORDER BY`: peers share a rank on both engines.
//! - `row_number()` only where its order is total: in a grouped `SELECT` whose `GROUP BY`
//!   expressions, none a `DOUBLE` or `REAL` (a group of -0.0 and 0.0 may show either), all
//!   appear among the partition and order keys. Elsewhere rows equal in the
//!   order may be numbered either way, differently by DuckDB and HANA: unsupported.
//!
//! The frame is DuckDB's default (with an `ORDER BY`, `RANGE BETWEEN UNBOUNDED PRECEDING AND
//! CURRENT ROW`, the current row's peers included; without, the whole partition), written
//! without a frame clause, as HANA's default is the same; or, for an aggregate, the whole
//! partition (`ROWS` or `RANGE BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING`), written
//! without the `ORDER BY`, which then changes nothing. Any other frame is unsupported (a
//! `ROWS` frame ending at the current row depends on the order of peers). An aggregate,
//! written without a frame clause, translates only where both engines' default frame is one
//! and verified (`Pair::default_frame`: SQL Server's is not).
//!
//! A partition key of one value for the whole statement (`current_user`) is dropped: one
//! partition either way.
//!
//! ## Errors
//!
//! Where the source fails at run time (DuckDB's `INTEGER` overflow of `+`, `-`, `*`, a `SUM`
//! past `HUGEINT`) the target may return a value (it may widen the type): an accepted
//! difference. The reverse is not exact: where the target fails on values that are ordinary
//! for the type and the source returns one, the pair declines (the target's
//! `narrow_arith_fails_bits`: arithmetic on a type the target computes in, failing past it,
//! as `Pair::computes` declines it on a type the target holds fewer values of). An integer
//! `+`, `-`, `*`, unary `-` (but of a literal) or narrowing `CAST` translates only where its
//! result past the type is an error on the source (or the same on both): a source whose
//! integer overflow is unverified (HANA's "may widen") declines it (`Pair::overflows_alike`).
//! Only trex's topology falls back to the source on a target error; the engine API has no
//! fallback for run-time errors.
//!
//! HANA's `CAST(DECIMAL AS DOUBLE)` is not correctly rounded: for a decimal of more than 17
//! significant digits it may differ by one unit in the last place from trex's scan, which
//! converts a `DECIMAL` as hdbconnect does (correctly rounded; for example
//! `9007199254740993.00000000000000000001` is `9007199254740992` on HANA and
//! `9007199254740994` in the scan). So a `DECIMAL` column that reaches an output column
//! unchanged (the column itself, through `*` or `t.*`, `min` or `max` of it, or a `coalesce` or
//! `CASE` whose every result is that same column or `NULL`) is written without the cast: HANA
//! returns the `DECIMAL`, and the scan converts it as on the DuckDB path, bit for bit. Not so
//! under `DISTINCT` (HANA would keep apart decimals that are one `DOUBLE` on DuckDB), for a
//! grouped column outside `min`/`max`, or in an `IN` subquery. Everywhere else (arithmetic,
//! comparisons, `GROUP BY`, `ORDER BY`, `DISTINCT`, a `coalesce` or `CASE` of different
//! columns) the cast stays, and with it an accepted difference of one unit in the last place
//! on such decimals. A `WITH` query's bare `DECIMAL` column is cast again where it is read.
//!
//! ## Names
//!
//! DuckDB matches every name ignoring case, quoted or not; HANA matches a quoted name exactly.
//! Each table is resolved through the [`crate::HanaCatalog`] to HANA's spelling of its schema, name
//! and columns, and every column reference is written qualified and quoted
//! (`"PERSON"."PERSON_ID"`), so HANA never resolves a name on its own. Names are compared in
//! ASCII lower case; a name DuckDB folds otherwise does not resolve, which fails closed. A
//! name that matches no column, or more than one, is unsupported. Table aliases, `WITH` names
//! and the columns of a `WITH` query are written in lower case, quoted.
//!
//! A table is `<catalog alias>.<schema>.<table>`, or, with a default schema, `<schema>.<table>`
//! or `<table>` (a one-part name is a `WITH` name first, as in DuckDB). Any other catalog
//! (DuckDB's own tables, `temp`, another attached database) is unsupported.
//!
//! A schema or table name the source wrote is looked up as the source reads it
//! (`Translator::catalog_lookup`, by the source's `Identifiers`): as written where the source
//! matches names ignoring case (DuckDB, SQL Server; the catalog matches as it does); else
//! folded where unquoted, as written where quoted, and found in that spelling, or in another
//! case only where the source's name is its folded spelling and the catalog's is the
//! target's (both created without quotes), or the target matches every name ignoring case
//! (DuckDB, SQL Server: it holds one table of a name in any case). A name the catalog has only
//! in another case otherwise, or in more than one case, is unsupported.
//!
//! A join's `ON` sees the tables to its left and its own, as in DuckDB.
//!
//! An unqualified name in `GROUP BY`, `HAVING` or `ORDER BY` that is also a select-list alias
//! (other than a column's alias of its own name): see "Select-list aliases". A position
//! (`ORDER BY 1`, `GROUP BY (1)`) is unsupported.
//!
//! ## Inner order
//!
//! trex returns rows in the order DuckDB's plan gives them, and DuckDB keeps the order of a
//! `WITH` query or derived table with an `ORDER BY` through projection and `WHERE` (D2E's
//! `SELECT BASEQUERY."value" FROM (… ORDER BY "value") BASEQUERY WHERE …` fills a sorted
//! list); HANA keeps no order there. So such an `ORDER BY` (with a `LIMIT`, also written in
//! the query, as the `LIMIT` depends on it), under the usual rules (its class sortable,
//! `NULL`s placed), must be on output columns of that query, and is written where the query
//! reading it keeps the order: one table in `FROM` (that query), no join, `GROUP BY`, `HAVING`,
//! `DISTINCT`, aggregate or window function, no subquery in its select list or `WHERE` (DuckDB
//! plans `IN`, `EXISTS` and scalar subqueries as joins, which may reorder rows), and no `ORDER
//! BY` of its own (which orders the rows instead). At the top it is written as the statement's
//! `ORDER BY`, on the columns of that table; in a `WITH` query or derived table it passes on
//! to the query reading that one. A query that does not keep the order is unsupported; an
//! `IN` or `EXISTS` subquery reads no order.
//!
//! ## Select-list aliases
//!
//! DuckDB reads an unqualified name of `ORDER BY`, `GROUP BY` or `HAVING` that is a
//! select-list alias as follows (the probes check each against the bundled DuckDB), and HANA
//! has no alias in `GROUP BY`, so the translation writes what DuckDB reads:
//!
//! - an `ORDER BY` item that is the bare name: the select item (the alias before a column of
//!   that name), written as the item's expression;
//! - the name inside an `ORDER BY` expression, or a bare `GROUP BY` name: a column of the
//!   query's own tables first, written as that column; a bare `GROUP BY` name no table has is
//!   the select item, written as its expression, unless it holds an aggregate, a window
//!   function or a subquery (an error on DuckDB);
//! - unsupported otherwise: the name inside an expression where no own table has the column,
//!   an alias that more than one select item has, an item with a window function, and any
//!   alias in `HAVING` (DuckDB reads a grouped column first, else the alias; HANA's reading
//!   is not verified).
//!
//! Each is written only where the source reads the name so too (`Pair::alias` and the
//! source's `QueryRules`), else declined: a source that reads the alias inside an `ORDER BY`
//! expression, or no alias in `GROUP BY`, or fails on a bare `ORDER BY` name that a column
//! of `*` also has.
//!
//! ## Text to integer
//!
//! DuckDB's `CAST(s AS INTEGER)` of text reads much that is no canonical integer (DuckDB
//! 1.5.3): `' 12'`, `'12 '`, `'12\n'` and `'\n12'` (whitespace), `'+12'`, `'012'` and `'-0'`
//! as 12, 12 and 0, `'1.5'` as 2, `'1.4'` as 1 and `'2.5'` as 3 (rounded), `'1e2'` as
//! 100, `'1_000'` as 1000, `'0x10'` as 16; `''`, `'12a'`, fullwidth digits and values out of
//! range fail (`Conversion Error`); `NULL` is `NULL`. `BIGINT` and `SMALLINT` alike, with their
//! own range. HANA's reading of those is not DuckDB's (or unverified), so the translation
//! casts only canonical text, an optional `-` and digits without a leading zero (or `0`)
//! within the type's range, and makes every other non-`NULL` text a HANA error:
//!
//! ```sql
//! CAST(CASE
//!   WHEN s LIKE_REGEXPR '^(0|-?[1-9][0-9]{0,8})\z' THEN s
//!   WHEN s LIKE_REGEXPR '^[1-9][0-9]{9}\z' AND s <= '2147483647' THEN s
//!   WHEN s LIKE_REGEXPR '^-[1-9][0-9]{9}\z' AND s <= '-2147483648' THEN s
//!   WHEN s IS NOT NULL THEN CONCAT(s, 'x')
//! END AS INTEGER)
//! ```
//!
//! A canonical text is the same integer on both. Of ten digits (the bound's length), text
//! order is number order, as the texts are ASCII digits of one length (after one `-`, the
//! larger magnitude is the larger text, so `s <= '-2147483648'` bounds a negative). Any other
//! text becomes a text ending in `x`, which no engine reads as a number: HANA fails
//! (`[339] invalid number`) and the statement runs on DuckDB, which either fails as well or
//! reads it otherwise. Where `s` is a searched `CASE`, the check is written at each of its
//! results that is not `NULL` (`CAST(CASE WHEN a = 406 THEN <check of stratum_2> ELSE NULL
//! END AS INTEGER)`, WebAPI's shape): the same value, as the check of `NULL` is `NULL`. `\z`:
//! see "Case mapping". The pair's rule: `Pair::checked_text_to_int`, from both engines'
//! `text_to_int` and the target's `checks` and `end_of_text`.
//!
//! ## Text order
//!
//! A text `ORDER BY` key (of a query or a window) is ordered alike where it is printable
//! ASCII, which DuckDB (UTF-8 bytes) and HANA (UTF-16 code units) both order by code point.
//! The key is written as `lower` is (see "Case mapping"), the value itself in place of
//! `LOWER(s)`: other text fails on HANA. `NULL` keeps its place (`NULLS LAST`/`FIRST`). The
//! pair's rule: `Pair::checked_text_order`.
//!
//! ## concat
//!
//! DuckDB's `concat(a, b, …)` skips `NULL` arguments (all `NULL`: `''`), and reads an integer
//! as its text. It is written
//!
//! ```sql
//! CASE WHEN LENGTH(COALESCE(a, '')) + LENGTH(COALESCE(b, '')) + … <= 5000
//!   THEN COALESCE(a, '') || COALESCE(b, '') || …
//!   ELSE CAST(CAST(CONCAT('x', COALESCE(a, '')) AS INTEGER) AS NVARCHAR(5000))
//! END
//! ```
//!
//! for text and integer arguments (an integer as `CAST(i AS NVARCHAR(5000))`, the canonical
//! text on both, as for `CAST`), a `NULL` literal left out, a `concat` argument read as its
//! own arguments (it is never `NULL`, so `concat(concat(a, b), c)` is `concat(a, b, c)`).
//! HANA's `''` is the empty text, not `NULL`. What HANA does with a concatenation past 5000
//! characters (its longest `NVARCHAR`) is not verified, so a longer result, counted by HANA's
//! `LENGTH` in HANA's own units, is a HANA error. Arguments of other classes (temporal text,
//! `DOUBLE`, …) are unsupported: their text differs. The pair's rule: `Pair::checked_concat`,
//! from the source's `concat` fact (`Edge::NullSkipped`) and the target's `concat_units`.
//!
//! ## Division
//!
//! DuckDB's `/` of integers, or of a `DECIMAL` and an integer, is a `DOUBLE`: both sides are
//! converted to `DOUBLE` and divided. For `n / d`, `n` an integer or an integral decimal
//! literal times one (`1.0 * x`, `100.0 * x`: DuckDB's `DECIMAL` product, the integer
//! `100 * x`), and `d` an integer, the translation writes
//!
//! ```sql
//! CASE WHEN n IS NULL OR d IS NULL THEN NULL
//!   WHEN n >= -2^53 AND n <= 2^53 AND d >= 1 AND d <= 2^53
//!     THEN CAST(n AS DOUBLE) / CAST(d AS DOUBLE)
//!   ELSE CAST(CAST(CONCAT('x', CAST(d AS NVARCHAR(5000))) AS INTEGER) AS DOUBLE)
//! END
//! ```
//!
//! (`n` as `CAST(x AS BIGINT) * 100` on HANA, which fails past `BIGINT` where DuckDB does
//! not). Within ±2^53 every integer is a `DOUBLE` exactly, on both engines: DuckDB converts
//! an integral `DECIMAL` exactly there (checked over 4 million values of every magnitude;
//! past 2^53 its conversion of a negative `DECIMAL` is not correctly rounded), so both divide
//! the same two `DOUBLE`s, correctly rounded. `d >= 1` leaves out what differs: a zero `n` by
//! a negative `d` is -0.0 on DuckDB (0.0 on HANA), and DuckDB's `x / 0` is infinite (DuckDB
//! 1.5.3) where HANA fails. Those, and values past 2^53, are a HANA error. The pair's rule:
//! `Pair::checked_division`, from the source's `int_div` and both engines' `ieee_double`.
//!
//! A divisor that is not a literal is otherwise written as it is where the pair's rule agrees
//! (`Pair::arithmetic`, both operands cast on `Rewrite::CastDst`). Where it does not and the
//! check does not apply, the decline is the zero quotient's sign where the engines' signed
//! zeros differ (whatever the operands), else the operands' or the rule's own reason.
//!
//! Each operand of a `/` is walked once, for the division as written and the checked one
//! (walked twice, a chain of n divisions would be walked 2^n times); the integer of an
//! integral `DECIMAL` literal times an integer is walked on its own too, so it is only taken
//! where it holds no `/`.
//!
//! ## Decimal output columns
//!
//! A top-level select item `CAST(x AS DECIMAL(p, s))` (`NUMERIC` alike; DuckDB's `DECIMAL`
//! without arguments is `DECIMAL(18, 3)`), or `round` of one to `k >= s` digits (which keeps
//! its value and type: `round(CAST(… AS NUMERIC), 5)` is `DECIMAL(18, 3)`), of a `DOUBLE` or
//! integer `x`, is written as `x` alone: the caller casts each output column to DuckDB's type
//! of it (see "Output columns"), and that cast is the same DuckDB conversion of the same
//! value, rounding included. Its column is of no class the translation compares or orders: it
//! is not under `DISTINCT`, nor an `ORDER BY` key through its alias. The pair's rule:
//! `Pair::caller_casts_output`, from the view (`View::source_casts_output`).
//!
//! ## Output columns
//!
//! The top-level select list is aliased `"c1"` … `"cN"`, `*` and `t.*` expanded from the
//! catalog in table order, so the caller reads the result by position. The caller casts each
//! column to DuckDB's type of it, so a result type may differ where every value converts
//! exactly (HANA's `INTEGER` for DuckDB's `BIGINT`, a bare `DECIMAL` the caller converts as
//! trex's scan does). A `TIMESTAMP` at midnight (`date_trunc`) is not an output column: its
//! text differs from HANA's `DATE`. The caller's part is in
//! [`crate::translate_duckdb_to_hana()`]'s documentation.
//!
//! ## Order
//!
//! DuckDB sorts `NULL` last in both directions unless told otherwise; HANA sorts it first
//! ascending. Every `ORDER BY` item, in a query or a window, says `NULLS FIRST` or
//! `NULLS LAST`. Between engines that sort `NULL`s alike by default an item says only what the
//! source wrote; a target without `NULLS FIRST` and `NULLS LAST` declines an order its default
//! does not give (`Pair::nulls`).

mod build;
mod calls;
mod concat;
mod division;
mod expr;
mod params;
pub(crate) mod regex;
mod scope;
mod select;
mod text_guard;
mod window;

#[cfg(test)]
#[path = "../exact_tests.rs"]
mod tests;

use super::is_parse_error;
use super::params::place::place;
use super::params::protect::protect;
use super::pipeline::{record, Plan, Stage};
use crate::engine::rules::pair;
use crate::engine::types::NType;
use crate::engine::{Admission, Mode, Options, Translated, ValueRule};
use crate::error::TranslateError;
use polyglot_sql::dialects::normalize_pair;
use polyglot_sql::Expression;
use scope::Translator;
use std::cell::Cell;

type Result<T> = std::result::Result<T, TranslateError>;

/// The parse to bind stages of `plan` ([`EnginePath::Direct`]) on `sql`, as calls: the
/// source's parser, the one `SELECT` taken, the semantic pass ([`Translator`], which asks the
/// pair's rules), the pair's spelling (polyglot's [`normalize_pair`]), and the target's
/// generator with each `?` placed ([`place`]). `opts.catalog` is the target's catalog, each
/// column seen through `opts.view`; `opts.params` the source types of the parameters `$1` …;
/// the output columns are named as `opts.output` says.
///
/// [`EnginePath::Direct`]: super::pipeline::EnginePath::Direct
pub(crate) fn translate(sql: &str, plan: &Plan, opts: &Options<'_>) -> Result<Translated> {
    let Some(pair) = pair(plan.from.engine, plan.to.engine, opts.view) else {
        return Err(TranslateError::Engine(format!(
            "internal error: no semantics for {} to {}",
            plan.from.display, plan.to.display
        )));
    };
    let Some(catalog) = opts.catalog else {
        return Err(TranslateError::Engine(format!(
            "internal error: the Exact stages of {} to {} without a catalog",
            plan.from.display, plan.to.display
        )));
    };
    let translator = Translator {
        pair: &pair,
        plan,
        catalog_alias: opts.names.catalog_alias.as_deref().unwrap_or(""),
        default_schema: opts.names.default_schema.as_deref(),
        catalog,
        view: opts.view,
        params: &opts.params,
        output: opts.output,
        used: opts.params.iter().map(|_| Cell::new(false)).collect(),
        upper: Cell::new(false),
    };
    // The protect stage (recorded by the caller): a source that numbers its `?` parameters in
    // the order they appear has each written `$n` for its reader, as the walker reads them
    // (`params::protect`; a `$$NAME$$` placeholder becomes a quoted name no catalog has).
    let protected;
    let numbers_question_marks = plan
        .from
        .source
        .as_ref()
        .is_some_and(|side| side.protect.numbers_question_marks());
    let sql = if numbers_question_marks {
        protected = protect(sql, &Default::default(), 0, plan.to.engine)
            .map_err(|e| match e {
                polyglot_sql::Error::Unsupported { feature, .. } => TranslateError::Unsupported {
                    construct: feature,
                    target: plan.to.engine.name().to_string(),
                },
                other => super::engine_error(&other),
            })?
            .0;
        protected.as_str()
    } else {
        sql
    };
    record(Stage::Parse);
    let statements = super::parse_builtin(sql, plan.from.base).map_err(|e| {
        if is_parse_error(&e) {
            TranslateError::Parse {
                statement: 1,
                message: e.to_string(),
            }
        } else {
            super::engine_error(&e)
        }
    })?;
    // The stage takes the statement's one `SELECT`, its calls in the walker's nodes.
    record(Stage::SourceNormalise);
    let statement = match <[Expression; 1]>::try_from(statements) {
        Ok([statement]) => statement,
        Err(_) => return translator.decline("input of other than one statement"),
    };
    // A call the reader gives as a plain function, as the typed node the walker reads
    // (`calls.rs`).
    let statement = crate::stack::grow(|| translator.typed_calls(statement))
        .map_err(|e| super::engine_error(&e))?;
    let Expression::Select(select) = statement else {
        return translator.decline(format!(
            "{} statement (only SELECT)",
            statement.variant_name()
        ));
    };
    record(Stage::Semantic);
    let (select, names) = translator.query(*select)?;
    record(Stage::Target);
    let written = normalize_pair(
        Expression::Select(Box::new(select)),
        plan.from.base,
        plan.to.base,
    )
    .map_err(|e| match e {
        polyglot_sql::Error::Unsupported { feature, .. } => TranslateError::Unsupported {
            construct: feature,
            target: plan.to.engine.name().to_string(),
        },
        other => super::engine_error(&other),
    })?;
    record(Stage::Generate);
    record(Stage::Bind);
    let (sql, binds) = place(written, plan.to.base, opts.param_style)?;
    // With an `upper` the case-mapping override admits only with ASCII text parameters, every
    // text parameter takes ASCII values only (see "Case mapping"): a parameter may reach `upper`
    // through a derived table, a `WITH` column or an expression, which the AST does not trace
    // back to it.
    let ascii = translator.upper.get();
    let rules = opts
        .params
        .iter()
        .zip(&translator.used)
        .map(|(ty, used)| {
            let text = matches!(ty, NType::Text { .. });
            ValueRule {
                ty: ty.clone(),
                used: used.get(),
                ascii: ascii && text,
                max_text_units: if text { pair.text_param_units() } else { None },
            }
        })
        .collect();
    Ok(Translated {
        statements: vec![sql],
        terminated: false,
        binds,
        admits: Admission { rules },
        columns: Some(names.len()),
        mode: Mode::Exact,
    })
}
