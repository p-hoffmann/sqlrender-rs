//! DuckDB SQL pushed down to SAP HANA (see [`crate::translate_duckdb_to_hana()`]).
//!
//! The statement is parsed by polyglot's DuckDB reader and rebuilt node by node; what is
//! rebuilt then goes through polyglot's DuckDB → HANA rewrites
//! (`polyglot_sql::dialects::duckdb_to_hana`, which own the HANA spelling of each call and
//! operator) and polyglot's HANA writer. Only what is on the allow-list below is rebuilt;
//! anything else is [`TranslateError::Unsupported`], never passed through, because the result
//! on HANA must be DuckDB's. This module owns what needs types or scopes: which operands a
//! construct takes, the type of what it returns, names, and the order of `NULL`s.
//!
//! ## What DuckDB sees
//!
//! DuckDB reads a HANA table through trex's HANA scan, which gives each column a DuckDB type:
//! `TINYINT` and `SMALLINT` → `SMALLINT`, `INTEGER`, `BIGINT`, `REAL` → `FLOAT`, `DOUBLE`,
//! `DECIMAL` and `SMALLDECIMAL` → `DOUBLE`, `BOOLEAN`, and everything else, `DATE`, `TIME`,
//! `SECONDDATE` and `TIMESTAMP` included, → `VARCHAR` (temporals as ISO text, a `TIMESTAMP`
//! with all its digits but trailing fractional zeros). The translation computes what DuckDB
//! computes on those types; a change to that mapping must change [`class_of`](types::class_of).
//!
//! ## Classes
//!
//! Every operand has a [`Class`](types::Class): a column's from its HANA type ([`HanaColumn::data_type`]),
//! a literal's from its kind, a call's from its result. Two operands compare (and mix in a
//! `CASE`, `COALESCE` or `IN`) only when DuckDB and HANA convert them alike:
//!
//! - integers with integers and with decimal literals (exact on both). A HANA `TINYINT` is
//!   unsigned (0 to 255), a `SMALLINT` on DuckDB: it is compared, ordered, grouped, returned,
//!   divided and cast, but never computed with in its own type (`+`, `-`, `*`, unary `-`,
//!   `sum`, `avg`, a `CASE` or `coalesce` mixing it with other integers), where HANA may keep
//!   the result within 0 to 255;
//! - `DOUBLE` with `DOUBLE` and with integers of up to 32 bits (converted exactly); a HANA
//!   `DECIMAL` column, `DOUBLE` on DuckDB, is written `CAST(c AS DOUBLE)` wherever it is
//!   computed or compared, and without the cast where it reaches an output column unchanged
//!   (see "Errors");
//! - `REAL` only with `REAL` (DuckDB compares `FLOAT` with a literal as `FLOAT`);
//! - text (`VARCHAR`, `NVARCHAR`) with text; `CHAR`, `NCHAR`, `ALPHANUM`, `SHORTTEXT`, LOBs and
//!   other types are unknown: selected as they are, never compared, grouped or computed. Text
//!   is equal alike on both, but ordered alike only against ASCII: DuckDB orders `VARCHAR` by
//!   UTF-8 bytes (code points), HANA by CESU-8 (UTF-16 code units), which puts U+E000 to U+FFFF
//!   after the characters past U+FFFF. So text is never ordered (`ORDER BY`, a window's
//!   `ORDER BY`, `min`, `max`), and `<`, `<=`, `>`, `>=` and `BETWEEN` take two texts only when
//!   one is a string literal (ASCII);
//! - a HANA `DATE`, `TIME`, `SECONDDATE` or `TIMESTAMP` column only with a column of the same
//!   type: DuckDB compares their ISO text, which orders as the values do, HANA the values. A
//!   `DATE` column against a `TIMESTAMP` column or against a string literal is a text
//!   comparison on DuckDB and a chronological one on HANA: unsupported;
//! - a DuckDB `DATE` (`CAST(… AS DATE)`, `DATE '…'`) with a `DATE` and with `date_trunc` of a
//!   `DATE`, a `TIMESTAMP` at midnight on DuckDB and a `DATE` on HANA (the same value; its
//!   text differs, so it is neither cast to `VARCHAR` nor an output column of the statement);
//! - `BOOLEAN` with `BOOLEAN`; `NULL` with any known class.
//!
//! A predicate (a comparison, `LIKE`, `IN`, `EXISTS`, `IS NULL`, …) is a condition only:
//! `WHERE`, `ON`, `HAVING`, `WHEN` and `AND`, `OR`, `NOT` take predicates and nothing else.
//!
//! ## Allow-list
//!
//! - One `SELECT` [`DISTINCT`], with a `WITH` (not recursive) at the top: `FROM` with catalog
//!   tables, `WITH` names and subqueries with an alias (derived tables), either a comma list
//!   or a chain of `CROSS`, `INNER`, `LEFT` and `FULL` joins (see "Joins"), `WHERE`,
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
//!   predicate or a decimal; not a bare literal or `NULL`. A `WITH` query names each computed
//!   item with an alias.
//! - Operands: columns; ASCII string literals (HANA reads a quoted literal as `VARCHAR`; no
//!   `N'…'`); integer literals within `INTEGER`; decimal literals
//!   of at most 18 digits; `DATE 'yyyy-mm-dd'`; `NULL`; parentheses; parameters `$n` of text and
//!   integer types (see "Parameters").
//! - `+`, `-`, `*` on integers (an integer result) or on `DOUBLE` and 32-bit integers (a
//!   `DOUBLE`); unary `-` on integers and numeric literals; `/` of an integer by an integer
//!   literal of at least 1 (a `DOUBLE`, both sides cast to `DOUBLE`). HANA returns no -0.0: it
//!   gives 0.0 where DuckDB gives -0.0 (`-x`, `x * y` and `x / y` of a zero and a negative), so
//!   a `DOUBLE` is negated, multiplied (but by an integer literal of at least 1) or divided
//!   only where its result cannot be -0.0 on DuckDB.
//! - `=`, `<>`, `<`, `<=`, `>`, `>=`, `[NOT] BETWEEN`, `[NOT] IN (list | subquery)`,
//!   `[NOT] EXISTS (subquery)`, text `[NOT] LIKE` a literal pattern without `_` or `\` (no
//!   `ESCAPE`; `_` is one code point on DuckDB, maybe one UTF-16 unit on HANA; whether either
//!   engine reads `\` as a default escape is unverified),
//!   `IS [NOT] NULL` (not of a predicate), `regexp_matches` of text (see "Regular
//!   expressions"), `upper(s)` compared with upper-case ASCII constants (see "Case
//!   mapping"), `AND`, `OR`, `NOT`.
//! - Subqueries see the tables of the queries around them (correlation); a name that would
//!   resolve, on HANA, to a table of the subquery instead is unsupported.
//! - `CASE` (searched or simple) and `coalesce` whose results are of one class.
//! - `count(*)`, `count(x)`, `count(DISTINCT x)` (a `BIGINT`); `min`, `max` of a comparable
//!   class other than text or `BOOLEAN` (HANA has no `MIN` or `MAX` of a `BOOLEAN`); `sum` of
//!   integers, written `CAST(SUM(x) AS BIGINT)` (DuckDB's `HUGEINT`; HANA fails beyond
//!   `BIGINT` where DuckDB does not); `avg` of 32-bit integers,
//!   written `(CAST(SUM(x) AS DOUBLE) / CAST(COUNT(x) AS DOUBLE))`, which is how DuckDB computes
//!   it (it averages `BIGINT` in `long double`, and sums floating point in an order of its own,
//!   so those are unsupported).
//! - Window functions: see "Windows".
//! - On text: `trim(s)` (spaces).
//! - On a DuckDB `DATE`: `year`, `month`, `day` (a `BIGINT`), `date_trunc('year' | 'month' |
//!   'day', d)` (see above),
//!   `date_diff('day' | 'month' | 'year', a, b)` (a `BIGINT`).
//! - `CAST` / `::` to `VARCHAR`: of text and of HANA temporal columns (already `VARCHAR` on
//!   DuckDB) no cast is written; of integers and a DuckDB `DATE` (short text)
//!   `NVARCHAR(5000)`; to `SMALLINT`, `INTEGER`, `BIGINT`
//!   from integers; to `DOUBLE` from integers, `DOUBLE` and `REAL`; to `DATE` from a HANA
//!   `DATE`, `SECONDDATE` or `TIMESTAMP` column, a DuckDB `DATE` or a `'yyyy-mm-dd'` literal.
//!
//! Not on it, among others: `lower`, `upper` as a value (DuckDB's `upper('ß')` is `'ẞ'`),
//! `ILIKE`,
//! `length` and `substring` (characters outside the BMP may count differently), `||` and
//! `replace` (HANA's behaviour past 5000 characters is unverified), `current_date` (DuckDB's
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
//! `NULL` on both.
//!
//! ## Case mapping
//!
//! DuckDB maps case one code point at a time (utf8proc's simple mapping: `upper('ß')` is
//! `'ẞ'`, the ligatures stay); HANA maps UTF-16 text, and its mapping beyond ASCII is not
//! DuckDB's, so `upper` and `lower` are never values (select items, operands, `GROUP BY`,
//! `ORDER BY`, `LIKE`, `<`, …). `upper(s)` of text `s` is accepted in a comparison with a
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
//! parameters ([`ParamRule::ascii`], checked by [`PushdownSql::admits`]), wherever they are: a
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
//! `lower` is declined. Observed on HANA Express (db-exec run 50822841778, table `cm` made by
//! a plain `CREATE TABLE`): `LOWER(s) IN (…)` in a `WHERE` matched U+0131 and U+017F as `i`
//! and `s` and did not match U+0130 or KELVIN SIGN as `i` and `k`, the reverse of DuckDB's
//! `lower`; a select-list `CASE WHEN LOWER(s) = …` over the same rows agreed with DuckDB.
//!
//! ## Parameters
//!
//! DuckDB's positional parameters `$1`, `$2`, … are accepted when the caller gives each one's
//! DuckDB type ([`DuckDbParamType`]): `VARCHAR`, or `TINYINT`, `SMALLINT`, `INTEGER` or `BIGINT`. A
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
//! [`PushdownSql::binds`] gives, for each `?` of the HANA statement in order, the parameter it
//! binds: a `$n` written twice, or copied by the translation (the argument of `avg`, the item an
//! `ORDER BY` alias names, a hoisted order), binds once per `?`.
//!
//! The values are not known when the statement is translated, so the translation says what they
//! must be ([`PushdownSql::params`], checked by [`PushdownSql::admits`]): of the parameter's
//! type, or `NULL`; a text of at most 5000 UTF-16 code units (it is an `NVARCHAR(5000)` on
//! HANA); and ASCII for a text parameter of a statement with `upper` (see "Case mapping"). A
//! caller MUST call [`PushdownSql::admits`] with the values of every execution before it binds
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
//! `ROWS` frame ending at the current row depends on the order of peers).
//!
//! A partition key of one value for the whole statement (`current_user`) is dropped: one
//! partition either way.
//!
//! ## Errors
//!
//! A statement that fails on HANA falls back to DuckDB. The reverse is an accepted
//! difference: where DuckDB fails at run time (`INTEGER` overflow of `+`, `-`, `*`, a `SUM`
//! past `HUGEINT`), HANA may return a value (it may widen the type).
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
//! Each table is resolved through the [`HanaCatalog`] to HANA's spelling of its schema, name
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
//! `NULLS LAST`.

mod build;
mod catalog;
mod expr;
mod params;
mod regex;
mod scope;
mod select;
mod types;
mod window;

pub use catalog::{HanaCatalog, HanaColumn, HanaTable};
pub use params::{DuckDbParamType, ParamRule, ParamValue, PushdownSql, MAX_TEXT_PARAM};

use super::is_parse_error;
use crate::error::TranslateError;
use polyglot_sql::expressions::Placeholder;
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{Dialect, DialectType, Expression};
use scope::Translator;
use std::cell::{Cell, RefCell};

const TARGET: &str = "hana";

type Result<T> = std::result::Result<T, TranslateError>;

fn unsupported<T>(construct: impl Into<String>) -> Result<T> {
    Err(TranslateError::Unsupported {
        construct: construct.into(),
        target: TARGET.to_string(),
    })
}

/// How names are compared: DuckDB's case-insensitive match, in ASCII.
fn key(name: &str) -> String {
    name.to_ascii_lowercase()
}

pub(crate) fn translate(
    sql: &str,
    catalog_alias: &str,
    default_schema: Option<&str>,
    catalog: &dyn HanaCatalog,
    params: &[DuckDbParamType],
) -> Result<PushdownSql> {
    let statements = super::parse_builtin(sql, DialectType::DuckDB).map_err(|e| {
        if is_parse_error(&e) {
            TranslateError::Parse {
                statement: 1,
                message: e.to_string(),
            }
        } else {
            super::engine_error(&e)
        }
    })?;
    let statement = match <[Expression; 1]>::try_from(statements) {
        Ok([statement]) => statement,
        Err(_) => return unsupported("DuckDB input of other than one statement"),
    };
    let Expression::Select(select) = statement else {
        return unsupported(format!(
            "DuckDB {} statement (only SELECT)",
            statement.variant_name()
        ));
    };
    let translator = Translator {
        catalog_alias,
        default_schema,
        catalog,
        params,
        used: params.iter().map(|_| Cell::new(false)).collect(),
        upper: Cell::new(false),
    };
    let (select, names) = translator.query(*select)?;
    let hana = polyglot_sql::dialects::duckdb_to_hana(Expression::Select(Box::new(select)))
        .map_err(|e| match e {
            polyglot_sql::Error::Unsupported { feature, .. } => TranslateError::Unsupported {
                construct: feature,
                target: TARGET.to_string(),
            },
            other => super::engine_error(&other),
        })?;
    let (sql, binds) = generate(hana)?;
    // With any `upper` in the statement, every text parameter takes ASCII values only (see
    // "Case mapping"): a parameter may reach `upper` through a derived table, a `WITH` column
    // or an expression, which the AST does not trace back to it.
    let upper = translator.upper.get();
    let params = params
        .iter()
        .zip(&translator.used)
        .map(|(&param_type, used)| ParamRule {
            param_type,
            used: used.get(),
            ascii: upper && param_type == DuckDbParamType::Varchar,
        })
        .collect();
    Ok(PushdownSql {
        sql,
        columns: names.len(),
        binds,
        params,
    })
}

/// The most `?` a statement may have: each takes one generation of the statement to place
/// (see [`generate`]).
const MAX_BINDS: usize = 256;

/// The HANA text of `hana`, each parameter written `?`, and the parameter (0-based) each `?`
/// binds, in the order of the text.
///
/// The translation writes parameter `$n` as a `?` numbered `n` (a `Placeholder` with index
/// `n`). Each such node is numbered again by occurrence, and the statement generated once with
/// every `?` bare and once per occurrence with only that one numbered (`?k`): the two texts
/// are the same up to that `?`, so where they first differ places it in the text. The text is
/// never parsed or edited.
fn generate(hana: Expression) -> Result<(String, Vec<usize>)> {
    let dialect = Dialect::get(DialectType::HANA);
    let render = |e: &Expression| dialect.generate(e).map_err(|e| super::engine_error(&e));
    // The parameter of each occurrence, by occurrence number (from 1).
    let occurrences: RefCell<Vec<usize>> = RefCell::new(Vec::new());
    let numbered = transform_all(hana, &|e| match e {
        Expression::Placeholder(Placeholder { index: Some(n) }) => {
            let mut o = occurrences.borrow_mut();
            o.push(n as usize - 1);
            Ok(Expression::Placeholder(Placeholder {
                index: Some(o.len() as u32),
            }))
        }
        other => Ok(other),
    })
    .map_err(|e| super::engine_error(&e))?;
    let occurrences = occurrences.into_inner();
    if occurrences.is_empty() {
        return Ok((render(&numbered)?, Vec::new()));
    }
    if occurrences.len() > MAX_BINDS {
        return unsupported(format!(
            "DuckDB statement with more than {MAX_BINDS} parameters in its HANA form"
        ));
    }
    // The statement with only occurrence `marked` numbered (none: the HANA statement).
    let with_marked = |marked: Option<u32>| -> Result<String> {
        let e = transform_all(numbered.clone(), &|e| match e {
            Expression::Placeholder(p) => Ok(Expression::Placeholder(Placeholder {
                index: p.index.filter(|k| Some(*k) == marked),
            })),
            other => Ok(other),
        })
        .map_err(|e| super::engine_error(&e))?;
        render(&e)
    };
    let sql = with_marked(None)?;
    let mut placed: Vec<(usize, usize)> = Vec::with_capacity(occurrences.len());
    for (k, &param) in occurrences.iter().enumerate() {
        let marked = with_marked(Some(k as u32 + 1))?;
        // The first byte that differs follows this occurrence's `?`.
        let at = sql
            .bytes()
            .zip(marked.bytes())
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| sql.len().min(marked.len()));
        if at == 0 || sql.as_bytes()[at - 1] != b'?' || placed.iter().any(|(p, _)| *p == at) {
            return Err(TranslateError::Engine(
                "a parameter could not be placed in the HANA statement".to_string(),
            ));
        }
        placed.push((at, param));
    }
    placed.sort_unstable();
    Ok((sql, placed.into_iter().map(|(_, param)| param).collect()))
}
