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
//! computes on those types; a change to that mapping must change [`class_of`].
//!
//! ## Classes
//!
//! Every operand has a [`Class`]: a column's from its HANA type ([`HanaColumn::data_type`]),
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

use super::is_parse_error;
use crate::error::TranslateError;
use polyglot_sql::expressions::{
    AggFunc, Alias, Between, BinaryOp, Case, Cast, Column, CountFunc, Cte, DataType, Exists, From,
    GroupBy, Having, Identifier, In, IsNull, Join, JoinKind, LikeOp, Limit, Literal, Null, Offset,
    OrderBy, Ordered, Over, Parameter, ParameterStyle, Paren, Placeholder, RegexOptions,
    RegexpFunc, Select, Star, Subquery, TableRef, TrimFunc, TrimPosition, UnaryFunc, UnaryOp,
    VarArgFunc, Where, WindowFrame, WindowFrameBound, WindowFrameKind, WindowFunction, With,
};
use polyglot_sql::traversal::{transform_all, ExpressionWalk};
use polyglot_sql::{Dialect, DialectType, Expression};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;

/// The HANA side of the names in a DuckDB statement: how HANA spells a schema, a table and
/// its columns, and the columns' types. DuckDB matches names ignoring case; HANA does not.
///
/// With a default schema, [`crate::translate_duckdb_to_hana()`] reads a one- or two-part
/// table name as a table of this catalog. DuckDB may read it otherwise: a session's temporary
/// table of that name comes first, and a two-part name may name a DuckDB catalog (`temp`,
/// `system`, `memory`, another attached database). The caller must make sure that cannot
/// happen, or pass no default schema.
pub trait HanaCatalog {
    /// The exact HANA spelling of the schema the DuckDB side binds `name` to, or None if it
    /// binds none. Where HANA has names equal ignoring case, it is the one the DuckDB side
    /// resolves (trex: the first match ignoring case in the catalog's listing order).
    fn schema(&self, name: &str) -> Option<String>;
    /// The exact HANA spelling of the table the DuckDB side binds `name` to (in the schema as
    /// [`HanaCatalog::schema`] spells it), resolved as for a schema, and its columns in
    /// declared order as the DuckDB side sees them; None if it binds none. A column name that
    /// still matches more than one of them ignoring case is declined by the translation.
    fn table(&self, schema: &str, name: &str) -> Option<HanaTable>;
}

/// A HANA table as [`HanaCatalog::table`] gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HanaTable {
    /// The table's name as HANA spells it.
    pub name: String,
    /// Its columns, in declared order.
    pub columns: Vec<HanaColumn>,
}

/// A column of a [`HanaTable`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HanaColumn {
    /// The column's name as HANA spells it.
    pub name: String,
    /// HANA's `DATA_TYPE_NAME` of the column (`SYS.TABLE_COLUMNS`, `SYS.VIEW_COLUMNS`), such as
    /// `INTEGER` or `NVARCHAR`.
    pub data_type: String,
}

/// The DuckDB type of a parameter `$n` of the statement: the type DuckDB binds it to when it
/// runs the statement with the caller's values (see "Parameters" in
/// [`crate::translate_duckdb_to_hana_with_params()`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuckDbParamType {
    /// `VARCHAR`.
    Varchar,
    /// `TINYINT` (8 bits, signed).
    TinyInt,
    /// `SMALLINT`.
    SmallInt,
    /// `INTEGER`.
    Integer,
    /// `BIGINT`.
    BigInt,
    /// Any other type: a statement that uses the parameter is unsupported.
    Other,
}

impl DuckDbParamType {
    /// The parameter type DuckDB names `name` (its `LogicalType` name: `VARCHAR`, `TINYINT`,
    /// `SMALLINT`, `INTEGER`, `BIGINT`, in any case); [`DuckDbParamType::Other`] for any other name.
    pub fn from_duckdb(name: &str) -> Self {
        match name.trim().to_ascii_uppercase().as_str() {
            "VARCHAR" => DuckDbParamType::Varchar,
            "TINYINT" => DuckDbParamType::TinyInt,
            "SMALLINT" => DuckDbParamType::SmallInt,
            "INTEGER" => DuckDbParamType::Integer,
            "BIGINT" => DuckDbParamType::BigInt,
            _ => DuckDbParamType::Other,
        }
    }
}

/// A parameter's value, as the caller would bind it (see [`PushdownSql::admits`]). Its `Debug`
/// shows the kind and a text's length, never the value.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ParamValue<'a> {
    /// `NULL`.
    Null,
    /// A text (for a `VARCHAR` parameter).
    Text(&'a str),
    /// An integer (for an integer parameter).
    Integer(i64),
}

impl std::fmt::Debug for ParamValue<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ParamValue::Null => f.write_str("Null"),
            ParamValue::Text(s) => write!(f, "Text(<{} bytes>)", s.len()),
            ParamValue::Integer(_) => f.write_str("Integer(<redacted>)"),
        }
    }
}

/// What the translation requires of the value of one parameter (see [`PushdownSql::admits`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParamRule {
    /// The parameter's type, as the caller gave it.
    pub param_type: DuckDbParamType,
    /// Whether the statement uses the parameter (binds it at least once).
    pub used: bool,
    /// Whether a text value must be ASCII: a text parameter of a statement with `upper` (see
    /// "Case mapping").
    pub ascii: bool,
}

/// The longest text value a parameter takes, in UTF-16 code units: it is an `NVARCHAR(5000)`
/// on HANA.
pub const MAX_TEXT_PARAM: usize = 5000;

/// A statement for HANA and the number of columns it returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushdownSql {
    /// The HANA statement. A parameter is written as a positional `?`.
    pub sql: String,
    /// The number of columns of its result.
    pub columns: usize,
    /// For each `?` of [`PushdownSql::sql`], in the order they appear, the index of the
    /// parameter it binds among those the caller gave (`$1` is 0). A `$n` that appears twice in
    /// the statement (or that the translation copies) appears twice. Empty without parameters.
    pub binds: Vec<usize>,
    /// For each parameter the caller gave, in order, what its value must be.
    pub params: Vec<ParamRule>,
}

impl PushdownSql {
    /// Whether HANA, with `values` bound (one per parameter the caller gave, in order: `$1`
    /// first), returns DuckDB's result. Each value of a used parameter must be `NULL` or of the
    /// parameter's type (a text for `VARCHAR`, an integer within the integer type's range), a
    /// text of at most [`MAX_TEXT_PARAM`] UTF-16 code units, and ASCII where [`ParamRule::ascii`]
    /// says so. Where it is false, the statement must run on DuckDB.
    ///
    /// The caller MUST call this with the values of every execution, before binding them: the
    /// translation holds only for admitted values, and a prepared statement executed again
    /// with other values must be checked again.
    pub fn admits(&self, values: &[ParamValue<'_>]) -> bool {
        values.len() == self.params.len()
            && self
                .params
                .iter()
                .zip(values)
                .all(|(rule, value)| !rule.used || admitted(rule, *value))
    }
}

/// Whether `value` meets `rule`.
fn admitted(rule: &ParamRule, value: ParamValue<'_>) -> bool {
    match (rule.param_type, value) {
        (DuckDbParamType::Other, _) => false,
        (_, ParamValue::Null) => true,
        (DuckDbParamType::Varchar, ParamValue::Text(s)) => {
            s.encode_utf16().count() <= MAX_TEXT_PARAM && (!rule.ascii || s.is_ascii())
        }
        (DuckDbParamType::TinyInt, ParamValue::Integer(n)) => i8::try_from(n).is_ok(),
        (DuckDbParamType::SmallInt, ParamValue::Integer(n)) => i16::try_from(n).is_ok(),
        (DuckDbParamType::Integer, ParamValue::Integer(n)) => i32::try_from(n).is_ok(),
        (DuckDbParamType::BigInt, ParamValue::Integer(_)) => true,
        _ => false,
    }
}

const TARGET: &str = "hana";

/// The construct of an inequality between two texts (see [`sortable`]).
const TEXT_ORDER: &str = "DuckDB <, <=, >, >= or BETWEEN of two texts (DuckDB orders UTF-8, \
     HANA UTF-16 code units)";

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

/// Whether DuckDB holds an integer in at most 32 bits (`SMALLINT`, `INTEGER`) or may hold it
/// wider (`BIGINT`, `HUGEINT`); and a HANA `TINYINT` column, a `SMALLINT` on DuckDB but unsigned
/// (0 to 255) on HANA.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Width {
    /// A HANA `TINYINT` column: compared, ordered, grouped and returned as it is, cast to a
    /// signed type (`CAST(t AS INTEGER)`), divided (`/` casts both sides to `DOUBLE`), but never
    /// computed with in its own type (`+`, `-`, `*`, unary `-`, `sum`, `avg`, or mixed with other
    /// integers in a `CASE` or `coalesce`): HANA may compute in `TINYINT`, which cannot leave 0
    /// to 255, where DuckDB computes in `SMALLINT`.
    Tiny,
    Narrow,
    Wide,
}

/// Whether integers of `w` compute alike on DuckDB and HANA (see [`Width::Tiny`]).
fn computes(w: Width) -> bool {
    w != Width::Tiny
}

/// The construct of a computation on a HANA `TINYINT` column (see [`Width::Tiny`]).
const NEGATIVE_ZERO: &str = "DuckDB unary - of a DOUBLE (DuckDB negates 0.0 to -0.0, HANA to 0.0)";

const MULTIPLY: &str = "DuckDB * of a DOUBLE other than by a positive integer literal (a zero \
    product may be -0.0 on DuckDB, 0.0 on HANA)";

const DIVIDE: &str = "DuckDB / other than of an integer by a positive integer literal (a zero \
    quotient may be -0.0 on DuckDB, 0.0 on HANA)";

const TINYINT: &str = "DuckDB computation on a HANA TINYINT (unsigned on HANA; cast it to INTEGER)";

/// What an operand is, as DuckDB computes with it (see the module documentation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Int(Width),
    /// A decimal literal (`DECIMAL` on DuckDB).
    Decimal,
    Double,
    /// `REAL` on HANA, `FLOAT` on DuckDB.
    Real,
    /// Text: HANA `VARCHAR` or `NVARCHAR`, DuckDB `VARCHAR`.
    Text,
    /// A DuckDB `DATE`.
    Date,
    /// A DuckDB `TIMESTAMP` at midnight (`date_trunc` of a `DATE`), a `DATE` on HANA: the same
    /// value, compared as one, but its text and its output type differ.
    Midnight,
    /// A HANA `DATE` column: ISO text on DuckDB.
    DateText,
    /// A HANA `TIME` column: ISO text on DuckDB.
    TimeText,
    /// A HANA `SECONDDATE` column: ISO text on DuckDB.
    SecondDateText,
    /// A HANA `TIMESTAMP` column: ISO text on DuckDB, with HANA's seven fractional digits
    /// less trailing zeros (and the point when none are left).
    TimestampText,
    Boolean,
    /// A predicate (a comparison, `IS NULL`, `AND`, …): a condition, never an operand.
    Predicate,
    /// `NULL`: compares with anything known.
    Null,
    /// A type without verified semantics (`CHAR`, `ALPHANUM`, LOBs, …).
    Unknown,
}

/// The class of a HANA column of `DATA_TYPE_NAME` `data_type`, and whether it is written as
/// `CAST(… AS DOUBLE)` (a `DECIMAL`, which DuckDB reads as `DOUBLE`).
fn class_of(data_type: &str) -> (Class, bool) {
    let class = match data_type.trim().to_ascii_uppercase().as_str() {
        "TINYINT" => Class::Int(Width::Tiny),
        "SMALLINT" | "INTEGER" => Class::Int(Width::Narrow),
        "BIGINT" => Class::Int(Width::Wide),
        "DECIMAL" | "SMALLDECIMAL" => return (Class::Double, true),
        "DOUBLE" => Class::Double,
        "REAL" => Class::Real,
        "VARCHAR" | "NVARCHAR" => Class::Text,
        "DATE" => Class::DateText,
        "TIME" => Class::TimeText,
        "SECONDDATE" => Class::SecondDateText,
        "TIMESTAMP" => Class::TimestampText,
        "BOOLEAN" => Class::Boolean,
        _ => Class::Unknown,
    };
    (class, false)
}

fn known(c: Class) -> bool {
    !matches!(c, Class::Unknown | Class::Predicate)
}

/// Whether DuckDB and HANA compare an `a` with a `b` alike.
fn comparable(a: Class, b: Class) -> bool {
    use Class::{Decimal, Double, Int};
    match (a, b) {
        (Class::Null, c) | (c, Class::Null) => known(c),
        (Int(_), Int(_)) | (Int(_), Decimal) | (Decimal, Int(_)) | (Decimal, Decimal) => true,
        (Double, Double) => true,
        (Double, Int(w)) | (Int(w), Double) => w <= Width::Narrow,
        // DuckDB compares a DATE with a TIMESTAMP as the TIMESTAMP of its midnight.
        (Class::Date | Class::Midnight, Class::Date | Class::Midnight) => true,
        _ => a == b && known(a),
    }
}

/// Whether values of class `c` that are equal are the same bits: not `DOUBLE` or `REAL`, where
/// -0.0 equals 0.0 (rows equal in such a key may still differ in output). HANA gives 0.0
/// where DuckDB gives -0.0, and the translation declines every DuckDB computation that can
/// make -0.0 of values without it (unary `-`, `*` and `/`: see "Allow-list"), so a group, a
/// `DISTINCT` row, `min` and `max` of a zero show 0.0 on both engines (the probes
/// `signed-zero-*`, `fixtures/duckdb_to_hana/probes.jsonl`).
fn exact(c: Class) -> bool {
    !matches!(c, Class::Double | Class::Real)
}

/// Whether DuckDB and HANA group, sort and tell apart values of class `c` alike. Text only
/// groups and tells apart alike: see [`sortable`].
fn orderable(c: Class) -> bool {
    c != Class::Null && comparable(c, c)
}

/// Whether DuckDB and HANA also order values of class `c` alike (`ORDER BY`, `min`, `max`): not
/// text. DuckDB orders `VARCHAR` by its UTF-8 bytes (code points); HANA orders by CESU-8 (UTF-16
/// code units), which puts the characters U+E000 to U+FFFF after those past U+FFFF (`'～'`
/// after `'😀'`). Two texts compare alike only when one is an ASCII literal ([`ascii_text`]).
fn sortable(c: Class) -> bool {
    orderable(c) && c != Class::Text
}

/// Whether `min` and `max` of class `c` agree: [`sortable`], and not `BOOLEAN`, of which HANA
/// has no `MIN` or `MAX` (`[266] inconsistent datatype`).
fn extremum(c: Class) -> bool {
    sortable(c) && c != Class::Boolean
}

/// Whether `e`, as written for HANA, is a string literal: ASCII (see "Allow-list"), so it
/// orders against any text alike on both engines (an ASCII character sorts before every other
/// character in UTF-8 and in UTF-16).
fn ascii_text(e: &Expression) -> bool {
    matches!(unparen(e), Expression::Literal(l) if matches!(l.as_ref(), Literal::String(_)))
}

/// The construct of `upper` or `lower` other than as "Case mapping" allows.
const CASE_MAPPING: &str = "DuckDB upper or lower other than upper of text compared by =, <> or \
     IN with ASCII constants without lower-case letters (DuckDB and HANA map case differently \
     beyond ASCII)";

/// The construct of a parameter as a bare `GROUP BY` or `ORDER BY` item.
const PARAMETER_KEY: &str = "DuckDB parameter as a GROUP BY or ORDER BY item (DuckDB may read \
     it as a position)";

/// A `GROUP BY` item with a parameter in it (`x + $1`, or an alias naming such an item): each
/// `?` is its own expression to HANA, which may not match a select item to the group.
const GROUP_BY_PARAMETER: &str = "DuckDB parameter in a GROUP BY item";

/// Whether `e` holds a parameter (`$n`, `?` or a named one) anywhere.
fn has_parameter(e: &Expression) -> bool {
    e.contains(|x| matches!(x, Expression::Parameter(_) | Expression::Placeholder(_)))
}

/// Whether `e` is `upper(…)`, in parentheses or not.
fn case_mapped(e: &Expression) -> bool {
    matches!(unparen(e), Expression::Upper(_))
}

/// Whether `e` is, in parentheses or not, an ASCII string literal without a lower-case letter
/// (`a` to `z`) or `upper` of an ASCII string literal: the same ASCII text on DuckDB and HANA,
/// which `upper(s)` equals exactly when a case-insensitive match would (see "Case mapping").
fn upper_constant(e: &Expression) -> bool {
    let ascii = |e: &Expression, lower_ok: bool| {
        matches!(unparen(e), Expression::Literal(l)
            if matches!(l.as_ref(), Literal::String(s)
                if s.is_ascii() && (lower_ok || !s.bytes().any(|b| b.is_ascii_lowercase()))))
    };
    match unparen(e) {
        Expression::Upper(f) => ascii(&f.this, true),
        e => ascii(e, false),
    }
}

/// The number `n` of a positional parameter `$n`; None for any other parameter.
fn dollar_index(p: &Parameter) -> Option<u32> {
    match (p.style, p.index, &p.name, &p.expression) {
        (ParameterStyle::Dollar, Some(n), None, None)
            if n >= 1 && !p.quoted && !p.string_quoted =>
        {
            Some(n)
        }
        _ => None,
    }
}

/// The number `n` of `e` if it is `$n`, in parentheses or not.
fn dollar_parameter(e: &Expression) -> Option<u32> {
    match unparen(e) {
        Expression::Parameter(p) => dollar_index(p),
        _ => None,
    }
}

/// The parameter `n` of `e`, if `e` is `upper($n)` (in parentheses or not): a constant against
/// `upper` of other text when its value is ASCII (see "Case mapping").
fn upper_parameter(e: &Expression) -> Option<u32> {
    match unparen(e) {
        Expression::Upper(f) => dollar_parameter(&f.this),
        _ => None,
    }
}

/// Whether DuckDB and HANA order an `a` of class `l` against a `b` of class `r` alike, the two
/// comparable: not two texts unless one is a string literal (see [`sortable`]).
fn inequality_ok(a: &Expression, l: Class, b: &Expression, r: Class) -> bool {
    !(l == Class::Text && r == Class::Text) || ascii_text(a) || ascii_text(b)
}

/// The class of a `CASE` or `coalesce` whose results are of `classes`, if they agree.
fn unify(classes: &[Class]) -> Option<Class> {
    let mut out = Class::Null;
    for &c in classes {
        out = match (out, c) {
            (o, Class::Null) => o,
            (Class::Null, c) if known(c) => c,
            (Class::Int(a), Class::Int(b)) if a == b || (computes(a) && computes(b)) => {
                Class::Int(a.max(b))
            }
            (o, c) if o == c => o,
            (Class::Date | Class::Midnight, Class::Date | Class::Midnight) => Class::Midnight,
            _ => return None,
        };
    }
    Some(out)
}

/// Whether DuckDB and HANA return a value of class `c` alike (after the caller's cast to
/// DuckDB's type of it).
fn outputs(c: Class) -> bool {
    !matches!(c, Class::Predicate | Class::Decimal | Class::Null)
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

struct Translator<'a> {
    catalog_alias: &'a str,
    default_schema: Option<&'a str>,
    catalog: &'a dyn HanaCatalog,
    /// The DuckDB types of the parameters `$1` … the caller gave.
    params: &'a [DuckDbParamType],
    /// Per parameter: whether the statement uses it.
    used: Vec<Cell<bool>>,
    /// Whether the statement translates an `upper`: every text parameter's value must then be
    /// ASCII (see "Case mapping").
    upper: Cell<bool>,
}

/// A column as written for HANA, with its class.
#[derive(Clone)]
struct Col {
    name: String,
    class: Class,
    /// Written `CAST(… AS DOUBLE)` (see [`class_of`]).
    as_double: bool,
}

/// A `WITH` query: its name and columns, as written for HANA (lower case).
struct CteDef {
    name: String,
    columns: Vec<Col>,
    /// Its `ORDER BY`, not written (see "Inner order").
    order: Vec<Pending>,
}

/// An item of the `ORDER BY` of a `WITH` query or derived table: the output column (by
/// position) it orders by, None if it is not one. Written where the query reading it keeps its
/// rows in order (see "Inner order").
#[derive(Clone, Copy)]
struct Pending {
    column: Option<usize>,
    desc: bool,
    nulls_first: bool,
}

/// A table of a `FROM` clause: the name DuckDB matches it by ([`key`]), the qualifier written
/// for HANA, and its columns as written for HANA.
struct Source {
    key: String,
    qualifier: String,
    columns: Vec<Col>,
    /// The order of a `WITH` query or derived table, not written (see "Inner order").
    order: Vec<Pending>,
}

/// Where a column reference is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Clause {
    Other,
    /// `GROUP BY`, `HAVING` and `ORDER BY`, where DuckDB may read a select-list alias (see
    /// "Select-list aliases").
    GroupBy,
    Having,
    OrderBy,
}

/// What a `SELECT` is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// The statement: output columns `c1` …, `ORDER BY` and `LIMIT` allowed.
    Top,
    /// A `WITH` query: its columns are named.
    Cte,
    /// The query of `IN (…)`: one column.
    In,
    /// The query of `EXISTS (…)`: its select list is not read (written `SELECT 1`).
    Exists,
}

/// The names one `SELECT` sees: its tables, its select-list aliases, and the queries around it.
struct Scope<'s, 't> {
    tr: &'s Translator<'t>,
    ctes: &'s [CteDef],
    sources: &'s [Source],
    /// The select list's aliases ([`key`]) that are not a column's alias of its own name.
    aliases: &'s HashSet<String>,
    /// The select list's output names ([`key`]: an alias, or a bare column's name), each with
    /// its DuckDB expression.
    items: &'s [(String, Expression)],
    /// The `GROUP BY` expressions, as written for HANA: no two rows of the `SELECT` share
    /// their values (see [`Scope::total`]).
    keys: Option<&'s [Expression]>,
    outer: Option<&'s Scope<'s, 't>>,
}

/// The parts of a `SELECT` the translation reads; everything else must be absent.
struct Parts {
    expressions: Vec<Expression>,
    from: Option<From>,
    joins: Vec<Join>,
    where_clause: Option<Where>,
    group_by: Option<GroupBy>,
    having: Option<Having>,
    order_by: Option<OrderBy>,
    limit: Option<Limit>,
    offset: Option<Offset>,
    distinct: bool,
    with: Option<With>,
}

fn parts(mut s: Select) -> Result<Parts> {
    let parts = Parts {
        expressions: std::mem::take(&mut s.expressions),
        from: s.from.take(),
        joins: std::mem::take(&mut s.joins),
        where_clause: s.where_clause.take(),
        group_by: s.group_by.take(),
        having: s.having.take(),
        order_by: s.order_by.take(),
        limit: s.limit.take(),
        offset: s.offset.take(),
        distinct: std::mem::take(&mut s.distinct),
        with: s.with.take(),
    };
    s.leading_comments.clear();
    s.post_select_comments.clear();
    s.source_dialect = None;
    if s != Select::new() {
        return unsupported(
            "DuckDB SELECT clause other than FROM, JOIN, WHERE, GROUP BY, HAVING, ORDER BY, \
             LIMIT and OFFSET",
        );
    }
    Ok(parts)
}

fn quoted(name: &str) -> Identifier {
    Identifier::quoted(name)
}

fn column(qualifier: &str, col: &Col) -> Expression {
    let e = Expression::Column(Box::new(Column {
        name: quoted(&col.name),
        table: Some(quoted(qualifier)),
        join_mark: false,
        trailing_comments: Vec::new(),
        span: None,
        inferred_type: None,
    }));
    if col.as_double {
        cast(e, double_type())
    } else {
        e
    }
}

fn double_type() -> DataType {
    DataType::Double {
        precision: None,
        scale: None,
    }
}

fn cast(this: Expression, to: DataType) -> Expression {
    Expression::Cast(Box::new(Cast {
        this,
        to,
        trailing_comments: Vec::new(),
        double_colon_syntax: false,
        format: None,
        default: None,
        inferred_type: None,
    }))
}

fn paren(this: Expression) -> Expression {
    Expression::Paren(Box::new(Paren {
        this,
        trailing_comments: Vec::new(),
    }))
}

fn number(n: &str) -> Expression {
    Expression::Literal(Box::new(Literal::Number(n.to_string())))
}

/// `e`, leaving `NULL` in its place.
fn take(e: &mut Expression) -> Expression {
    std::mem::replace(e, Expression::Null(Null))
}

/// `e` without the parentheses around it.
fn unparen(mut e: &Expression) -> &Expression {
    while let Expression::Paren(p) = e {
        e = &p.this;
    }
    e
}

/// A `WITH` as the translation reads it, without its queries: anything else is unsupported.
fn plain_with(with: &With) -> bool {
    let mut rest = with.clone();
    rest.ctes.clear();
    rest.leading_comments.clear();
    rest == With {
        ctes: Vec::new(),
        recursive: false,
        leading_comments: Vec::new(),
        search: None,
    }
}

/// A `WITH` query as the translation reads it (`name AS (query)`), without its name and query.
fn plain_cte(cte: &Cte) -> bool {
    let mut rest = cte.clone();
    rest.alias = Identifier::new("");
    rest.this = Expression::Null(Null);
    rest.comments.clear();
    rest == Cte {
        alias: Identifier::new(""),
        this: Expression::Null(Null),
        columns: Vec::new(),
        materialized: None,
        key_expressions: Vec::new(),
        alias_first: true,
        comments: Vec::new(),
    }
}

/// A join as the translation reads it (`[INNER | LEFT [OUTER] | FULL [OUTER] | CROSS] JOIN t
/// [ON …]` or a comma), without its table, condition and kind.
fn plain_join(join: &Join) -> bool {
    let mut rest = join.clone();
    rest.this = Expression::Null(Null);
    rest.on = None;
    rest.kind = JoinKind::Inner;
    rest.use_inner_keyword = false;
    rest.use_outer_keyword = false;
    rest.comments.clear();
    rest == Join {
        this: Expression::Null(Null),
        on: None,
        using: Vec::new(),
        kind: JoinKind::Inner,
        use_inner_keyword: false,
        use_outer_keyword: false,
        deferred_condition: false,
        join_hint: None,
        match_condition: None,
        pivots: Vec::new(),
        comments: Vec::new(),
        nesting_group: 0,
        directed: false,
        nearest: None,
    }
}

/// A `FULL JOIN` the translation takes (see "Joins"): not in a subquery that may be correlated
/// (`in_subquery`: DuckDB decorrelates through the join), nor with a subquery in its `ON`.
fn full_join_ok(join: &Join, in_subquery: bool) -> Result<()> {
    if in_subquery {
        return unsupported("DuckDB FULL JOIN in an IN or EXISTS subquery");
    }
    let subquery = |e: &Expression| matches!(e, Expression::Select(_) | Expression::Subquery(_));
    if join.on.as_ref().is_some_and(|on| on.contains(subquery)) {
        return unsupported("DuckDB subquery in a FULL JOIN condition");
    }
    Ok(())
}

/// A `*` as the translation reads it (`*` or `t.*`), without its table.
fn plain_star(star: &Star) -> bool {
    let mut rest = star.clone();
    rest.table = None;
    rest.trailing_comments.clear();
    rest.span = None;
    rest == Star {
        ilike: None,
        table: None,
        except: None,
        replace: None,
        rename: None,
        trailing_comments: Vec::new(),
        span: None,
    }
}

/// An aggregate as the translation reads it (`f(x)`), without its argument.
fn plain_agg(agg: &AggFunc) -> bool {
    let mut rest = agg.clone();
    rest.this = Expression::Null(Null);
    rest.name = None;
    rest.inferred_type = None;
    rest == AggFunc {
        this: Expression::Null(Null),
        distinct: false,
        filter: None,
        order_by: Vec::new(),
        name: None,
        ignore_nulls: None,
        having_max: None,
        limit: None,
        inferred_type: None,
    }
}

/// A non-negative integer literal within `INTEGER` (`LIMIT`, `OFFSET`).
fn row_count(e: &Expression) -> bool {
    matches!(e, Expression::Literal(l) if matches!(l.as_ref(), Literal::Number(n) if is_number(n) && !n.contains('.')))
}

/// A numeric literal (in parentheses or not).
fn numeric_literal(e: &Expression) -> bool {
    matches!(unparen(e), Expression::Literal(l) if matches!(l.as_ref(), Literal::Number(_)))
}

/// An integer literal of at least 1 (in parentheses or not): a `DOUBLE` times it is zero only
/// when the `DOUBLE` is (no underflow), and an integer over it is zero only when the integer is.
fn positive_integer(e: &Expression) -> bool {
    matches!(unparen(e), Expression::Literal(l) if matches!(l.as_ref(), Literal::Number(n)
        if is_number(n) && !n.contains('.') && n.bytes().any(|b| b != b'0')))
}

/// The integer literal 0.
fn is_zero(e: &Expression) -> bool {
    match e {
        Expression::Literal(l) => {
            matches!(l.as_ref(), Literal::Number(n) if n.bytes().all(|b| b == b'0'))
        }
        _ => false,
    }
}

impl Translator<'_> {
    /// The top-level query, and its output column names (`c1` …).
    fn query(&self, s: Select) -> Result<(Select, Vec<Col>)> {
        let mut parts = parts(s)?;
        let mut ctes = Vec::new();
        let with = match parts.with.take() {
            None => None,
            Some(with) => Some(self.with(with, &mut ctes)?),
        };
        let (mut out, names, _) = self.select(parts, &ctes, Mode::Top, None)?;
        out.with = with;
        Ok((out, names))
    }

    fn with(&self, mut with: With, defs: &mut Vec<CteDef>) -> Result<With> {
        if !plain_with(&with) {
            return unsupported("DuckDB recursive WITH or WITH option");
        }
        let mut ctes = Vec::with_capacity(with.ctes.len());
        for mut cte in std::mem::take(&mut with.ctes) {
            if !plain_cte(&cte) {
                return unsupported("DuckDB WITH query with a column list or options");
            }
            let name = key(&cte.alias.name);
            if defs.iter().any(|d| d.name == name) {
                return unsupported("DuckDB WITH name used twice");
            }
            let Expression::Select(body) = take(&mut cte.this) else {
                return unsupported("DuckDB WITH query other than SELECT");
            };
            let body = parts(*body)?;
            if body.with.is_some() {
                return unsupported("DuckDB nested WITH");
            }
            let (body, columns, order) = self.select(body, defs, Mode::Cte, None)?;
            cte.alias = quoted(&name);
            cte.this = Expression::Select(Box::new(body));
            cte.comments.clear();
            ctes.push(cte);
            defs.push(CteDef {
                name,
                columns,
                order,
            });
        }
        with.ctes = ctes;
        with.leading_comments.clear();
        Ok(with)
    }

    /// One `SELECT` and its output columns: `c1` … at the top, else the names DuckDB gives
    /// its columns, in lower case. One level of the recursion through subqueries: on a new
    /// stack segment if little is left (see `stack.rs`).
    fn select(
        &self,
        p: Parts,
        ctes: &[CteDef],
        mode: Mode,
        outer: Option<&Scope<'_, '_>>,
    ) -> Result<(Select, Vec<Col>, Vec<Pending>)> {
        crate::stack::grow(|| self.select_at(p, ctes, mode, outer))
    }

    fn select_at(
        &self,
        p: Parts,
        ctes: &[CteDef],
        mode: Mode,
        outer: Option<&Scope<'_, '_>>,
    ) -> Result<(Select, Vec<Col>, Vec<Pending>)> {
        if p.with.is_some() {
            return unsupported("DuckDB WITH in a subquery");
        }
        if matches!(mode, Mode::In | Mode::Exists)
            && (p.order_by.is_some() || p.limit.is_some() || p.offset.is_some())
        {
            return unsupported("DuckDB ORDER BY or LIMIT in an IN or EXISTS subquery");
        }
        let Some(from) = p.from else {
            return unsupported("DuckDB SELECT without FROM");
        };
        let comma =
            from.expressions.len() > 1 || p.joins.iter().any(|j| j.kind == JoinKind::Implicit);
        let explicit = p.joins.iter().any(|j| j.kind != JoinKind::Implicit);
        // Whether this SELECT keeps the order of rows of its one table (see "Inner order"):
        // only projection and WHERE, without a subquery.
        let window_or_aggregate = |e: &Expression| {
            matches!(
                e,
                Expression::Count(_)
                    | Expression::Sum(_)
                    | Expression::Avg(_)
                    | Expression::Min(_)
                    | Expression::Max(_)
                    | Expression::WindowFunction(_)
            )
        };
        let subquery = |e: &Expression| {
            matches!(
                e,
                Expression::Select(_) | Expression::Subquery(_) | Expression::Exists(_)
            )
        };
        let keeps_order = from.expressions.len() == 1
            && p.joins.is_empty()
            && !p.distinct
            && p.group_by.is_none()
            && p.having.is_none()
            && !p
                .expressions
                .iter()
                .any(|e| e.contains(window_or_aggregate) || e.contains(subquery))
            // DuckDB plans an IN, EXISTS or scalar subquery as a join (SEMI, ANTI, MARK), which
            // may reorder the rows.
            && !p.where_clause.as_ref().is_some_and(|w| w.this.contains(subquery));
        if comma && explicit {
            // `FROM a, b JOIN c ON …` joins `b` and `c` first: `ON` cannot see `a`.
            return unsupported("DuckDB FROM mixing a comma list and JOIN");
        }
        let mut out = Select::new();
        let mut sources = Vec::new();
        let mut from_out = Vec::with_capacity(from.expressions.len());
        for e in from.expressions {
            from_out.push(self.table(e, ctes, &mut sources)?);
        }
        out.from = Some(From {
            expressions: from_out,
        });
        let no_aliases = HashSet::new();
        for join in p.joins {
            if join.kind == JoinKind::Full {
                full_join_ok(&join, outer.is_some())?;
            }
            let mut join = self.join(join, ctes, &mut sources)?;
            if let Some(on) = join.on.take() {
                // The tables to the left of the join, and its own.
                let scope = Scope {
                    tr: self,
                    ctes,
                    sources: &sources,
                    aliases: &no_aliases,
                    items: &[],
                    keys: None,
                    outer,
                };
                join.on = Some(scope.condition(on)?);
            }
            out.joins.push(join);
        }

        let aliases: HashSet<String> = p
            .expressions
            .iter()
            .filter_map(|e| match e {
                Expression::Alias(a) => {
                    let alias = key(&a.alias.name);
                    match &a.this {
                        Expression::Column(c) if key(&c.name.name) == alias => None,
                        _ => Some(alias),
                    }
                }
                _ => None,
            })
            .collect();
        let items: Vec<(String, Expression)> = p
            .expressions
            .iter()
            .filter_map(|e| match e {
                Expression::Alias(a) => Some((key(&a.alias.name), a.this.clone())),
                Expression::Column(c) => Some((key(&c.name.name), e.clone())),
                _ => None,
            })
            .collect();
        // GROUP BY first: its expressions tell which orders are total (see `Scope::total`).
        let (group_by, keys_exact) = match p.group_by {
            None => (None, false),
            Some(g) => {
                let pre = Scope {
                    tr: self,
                    ctes,
                    sources: &sources,
                    aliases: &aliases,
                    items: &items,
                    keys: None,
                    outer,
                };
                let (exprs, exact) = pre.group_by(g)?;
                (Some(exprs), exact)
            }
        };
        let scope = Scope {
            tr: self,
            ctes,
            sources: &sources,
            aliases: &aliases,
            items: &items,
            // Only keys equal in value exactly when equal in bits (see `Scope::total`).
            keys: group_by.as_deref().filter(|_| keys_exact),
            outer,
        };

        if mode == Mode::Exists {
            // EXISTS reads whether there is a row, not the select list; only items that cannot
            // change the number of rows (no aggregate) are accepted.
            // The columns must still resolve, as DuckDB binds them.
            for item in &p.expressions {
                match item {
                    Expression::Star(star) if plain_star(star) && star.table.is_none() => {}
                    Expression::Literal(_) => {}
                    Expression::Column(c) => {
                        scope.column((**c).clone(), Clause::Other)?;
                    }
                    _ => {
                        return unsupported(
                            "DuckDB EXISTS select list other than *, a literal or columns",
                        )
                    }
                }
            }
            out.expressions.push(number("1"));
        }
        let mut names: Vec<Col> = Vec::new();
        if mode != Mode::Exists {
            let mut items = Vec::new();
            for item in p.expressions {
                scope.item(item, mode, &mut items)?;
            }
            if mode == Mode::In && items.len() != 1 {
                return unsupported("DuckDB IN subquery of other than one column");
            }
            // A HANA DECIMAL value reaching an output column unchanged is written without its
            // `CAST(… AS DOUBLE)` (see "Errors" above). Not under DISTINCT (HANA would tell
            // apart decimals DuckDB reads as one DOUBLE), nor a grouped column outside an
            // aggregate (it must stay as `GROUP BY` writes it), nor in an `IN` subquery (compared).
            let bare_ok = matches!(mode, Mode::Top | Mode::Cte) && !p.distinct;
            let grouped = group_by.is_some();
            for (i, (e, col)) in items.into_iter().enumerate() {
                let (e, bare) = match bare_ok.then(|| scope.bare_decimal(&e, grouped)).flatten() {
                    Some(bare) => (bare, true),
                    None => (e, false),
                };
                // Every output column passes here, `*` and `t.*` expanded included.
                if mode == Mode::Top && col.class == Class::Midnight {
                    return unsupported(
                        "DuckDB TIMESTAMP of date_trunc as an output column (a DATE on HANA)",
                    );
                }
                if p.distinct && !orderable(col.class) {
                    return unsupported(format!("DuckDB DISTINCT on {:?}", col.class));
                }
                let col = match mode {
                    Mode::Top => Col {
                        name: format!("c{}", i + 1),
                        ..col
                    },
                    _ if names.iter().any(|n| n.name == col.name) => {
                        return unsupported("DuckDB WITH query with a column name used twice")
                    }
                    _ => col,
                };
                out.expressions.push(Expression::Alias(Box::new(Alias::new(
                    e,
                    quoted(&col.name),
                ))));
                // A WITH query's bare DECIMAL column is cast again where it is read.
                names.push(Col {
                    as_double: bare,
                    ..col
                });
            }
        }
        out.distinct = p.distinct;

        if let Some(w) = p.where_clause {
            out.where_clause = Some(Where {
                this: scope.condition(w.this)?,
            });
        }
        if let Some(exprs) = &group_by {
            out.group_by = Some(GroupBy {
                expressions: exprs.clone(),
                all: None,
                totals: false,
                comments: Vec::new(),
            });
        }
        if let Some(h) = p.having {
            out.having = Some(Having {
                this: scope.condition_in(h.this, Clause::Having)?,
                comments: Vec::new(),
            });
        }
        let mut order = Vec::new();
        if let Some(o) = p.order_by {
            if o.siblings {
                return unsupported("DuckDB ORDER SIBLINGS BY");
            }
            for mut ord in o.expressions {
                // A bare alias is the select item it names (see "Select-list aliases").
                let clause = match scope.alias_item(&ord.this, Clause::OrderBy)? {
                    Some(item) => {
                        ord.this = item;
                        Clause::Other
                    }
                    None => Clause::OrderBy,
                };
                order.push(scope.ordered(ord, clause)?);
            }
        }
        match (p.limit, p.offset) {
            (None, None) => {}
            (Some(limit), offset) => {
                if limit.percent || !row_count(&limit.this) {
                    return unsupported("DuckDB LIMIT other than an INTEGER literal");
                }
                // Rows equal in the order may be cut either way, by DuckDB and by HANA: the
                // order must be total (see `Scope::total`), or rows equal in it must be equal in
                // every output column, bit for bit: not a DOUBLE or REAL (-0.0 and 0.0 are
                // equal). `LIMIT 0` returns no row either way.
                let by: Vec<&Expression> = order.iter().map(|o| &o.this).collect();
                let outputs = || {
                    out.expressions.iter().map(|e| match e {
                        Expression::Alias(a) => &a.this,
                        e => e,
                    })
                };
                let identical =
                    || names.iter().all(|c| exact(c.class)) && outputs().all(|e| by.contains(&e));
                let total = !by.is_empty() && (scope.total(&by) || identical());
                if !total && !is_zero(&limit.this) {
                    return unsupported(
                        "DuckDB LIMIT or OFFSET without an ORDER BY that orders every row",
                    );
                }
                out.limit = Some(Limit {
                    this: limit.this,
                    percent: false,
                    comments: Vec::new(),
                });
                if let Some(offset) = offset {
                    if offset.rows.is_some() || !row_count(&offset.this) {
                        return unsupported("DuckDB OFFSET other than an INTEGER literal");
                    }
                    out.offset = Some(Offset {
                        this: offset.this,
                        rows: None,
                    });
                }
            }
            (None, Some(_)) => return unsupported("DuckDB OFFSET without LIMIT"),
        }
        // An order of its table that this SELECT keeps: hoisted (see "Inner order").
        let inner: Vec<&Source> = sources.iter().filter(|s| !s.order.is_empty()).collect();
        if order.is_empty() && !inner.is_empty() && !matches!(mode, Mode::In | Mode::Exists) {
            if !(keeps_order && inner.len() == 1) {
                return unsupported(
                    "DuckDB ORDER BY of a WITH query or derived table whose order the query \
                     reading it does not keep",
                );
            }
            let s = inner[0];
            for o in &s.order {
                let Some(i) = o.column else {
                    return unsupported(
                        "DuckDB ORDER BY of a WITH query or derived table on other than its \
                         output columns",
                    );
                };
                let by = column(&s.qualifier, &s.columns[i]);
                let mut item = if o.desc {
                    Ordered::desc(by)
                } else {
                    Ordered::asc(by)
                };
                item.nulls_first = Some(o.nulls_first);
                order.push(item);
            }
        }
        // A WITH query's or derived table's order, its own or kept from its table, passes to
        // the query reading it, on its output columns (see "Inner order"); it is written here
        // too under a LIMIT, which it decides.
        let pending: Vec<Pending> = if mode == Mode::Cte {
            order
                .iter()
                .map(|o| Pending {
                    column: out.expressions.iter().position(|e| match e {
                        Expression::Alias(a) => a.this == o.this,
                        e => *e == o.this,
                    }),
                    desc: o.desc,
                    nulls_first: o.nulls_first == Some(true),
                })
                .collect()
        } else {
            Vec::new()
        };
        if !order.is_empty() && (mode == Mode::Top || out.limit.is_some()) {
            out.order_by = Some(OrderBy {
                expressions: order,
                siblings: false,
                comments: Vec::new(),
            });
        }
        Ok((out, names, pending))
    }

    /// A join with its table written for HANA, its condition still as DuckDB wrote it.
    fn join(&self, mut join: Join, ctes: &[CteDef], sources: &mut Vec<Source>) -> Result<Join> {
        let kind_ok = match join.kind {
            JoinKind::Implicit | JoinKind::Cross => join.on.is_none(),
            JoinKind::Inner | JoinKind::Left | JoinKind::Full => join.on.is_some(),
            _ => false,
        };
        if !join.using.is_empty() {
            return unsupported("DuckDB JOIN … USING");
        }
        if !plain_join(&join) || !kind_ok {
            return unsupported(format!("DuckDB {:?} join", join.kind));
        }
        join.this = self.table(take(&mut join.this), ctes, sources)?;
        join.comments.clear();
        match join.kind {
            JoinKind::Inner => join.use_inner_keyword = true,
            JoinKind::Full => join.use_outer_keyword = true,
            _ => {}
        }
        Ok(join)
    }

    /// A table of `FROM` or `JOIN`, written for HANA, its [`Source`] added to `sources`.
    fn table(
        &self,
        e: Expression,
        ctes: &[CteDef],
        sources: &mut Vec<Source>,
    ) -> Result<Expression> {
        let t = match e {
            Expression::Table(t) => t,
            Expression::Subquery(s) => return self.derived(*s, ctes, sources),
            e => return unsupported(format!("DuckDB {} in FROM", e.variant_name())),
        };
        let mut rest = (*t).clone();
        let mut base = TableRef::new("");
        for r in [&mut rest, &mut base] {
            r.name = Identifier::new("");
            r.schema = None;
            r.catalog = None;
            r.alias = None;
            r.alias_explicit_as = false;
            r.leading_comments.clear();
            r.trailing_comments.clear();
            r.span = None;
        }
        if rest != base {
            return unsupported("DuckDB table reference with options");
        }
        let catalog = t.catalog.as_ref().map(|i| i.name.as_str());
        let schema = t.schema.as_ref().map(|i| i.name.as_str());
        let name = t.name.name.as_str();
        let cte = match (catalog, schema) {
            (None, None) => ctes.iter().find(|c| c.name == key(name)),
            _ => None,
        };
        let mut out = TableRef::new("");
        let source = match cte {
            Some(cte) => {
                out.name = quoted(&cte.name);
                Source {
                    key: cte.name.clone(),
                    qualifier: cte.name.clone(),
                    columns: cte.columns.clone(),
                    order: cte.order.clone(),
                }
            }
            None => {
                let (schema, name) = self.hana_name(catalog, schema, name)?;
                let Some(schema) = self.catalog.schema(schema) else {
                    return unsupported("DuckDB table in a schema unknown to HANA");
                };
                let Some(table) = self.catalog.table(&schema, name) else {
                    return unsupported("DuckDB table unknown to HANA");
                };
                out.name = quoted(&table.name);
                out.schema = Some(quoted(&schema));
                Source {
                    key: key(&table.name),
                    qualifier: table.name,
                    columns: table
                        .columns
                        .into_iter()
                        .map(|c| {
                            let (class, as_double) = class_of(&c.data_type);
                            Col {
                                name: c.name,
                                class,
                                as_double,
                            }
                        })
                        .collect(),
                    order: Vec::new(),
                }
            }
        };
        let source = match t.alias.as_ref().map(|a| key(&a.name)) {
            Some(alias) => {
                out.alias = Some(quoted(&alias));
                out.alias_explicit_as = true;
                Source {
                    key: alias.clone(),
                    qualifier: alias,
                    ..source
                }
            }
            None => source,
        };
        if sources.iter().any(|s| s.key == source.key) {
            return unsupported("DuckDB FROM with a table name used twice");
        }
        sources.push(source);
        Ok(Expression::Table(Box::new(out)))
    }

    /// A subquery in `FROM` (a derived table), written for HANA, its [`Source`] added to
    /// `sources`. It is read as a `WITH` query is (its columns named, their classes kept), in
    /// a scope of its own: DuckDB would let it read the tables around it (a lateral join), and a
    /// name it does not find among its own tables is unsupported.
    fn derived(
        &self,
        s: Subquery,
        ctes: &[CteDef],
        sources: &mut Vec<Source>,
    ) -> Result<Expression> {
        let Subquery {
            this,
            alias,
            column_aliases,
            order_by,
            limit,
            offset,
            distribute_by,
            sort_by,
            cluster_by,
            lateral,
            ..
        } = s;
        if !column_aliases.is_empty()
            || order_by.is_some()
            || limit.is_some()
            || offset.is_some()
            || distribute_by.is_some()
            || sort_by.is_some()
            || cluster_by.is_some()
            || lateral
        {
            return unsupported("DuckDB subquery in FROM with a column list, LATERAL or options");
        }
        let Some(alias) = alias else {
            return unsupported("DuckDB subquery in FROM without an alias");
        };
        let Expression::Select(body) = this else {
            return unsupported("DuckDB subquery in FROM other than SELECT");
        };
        let (body, columns, order) = self.select(parts(*body)?, ctes, Mode::Cte, None)?;
        let name = key(&alias.name);
        if sources.iter().any(|s| s.key == name) {
            return unsupported("DuckDB FROM with a table name used twice");
        }
        sources.push(Source {
            key: name.clone(),
            qualifier: name.clone(),
            columns,
            order,
        });
        Ok(Expression::Subquery(Box::new(Subquery {
            this: Expression::Select(Box::new(body)),
            alias: Some(quoted(&name)),
            column_aliases: Vec::new(),
            alias_explicit_as: true,
            alias_keyword: None,
            order_by: None,
            limit: None,
            offset: None,
            distribute_by: None,
            sort_by: None,
            cluster_by: None,
            lateral: false,
            modifiers_inside: false,
            trailing_comments: Vec::new(),
            inferred_type: None,
        })))
    }

    /// A parameter `$n`, written as a typed `?` numbered `n` (see "Parameters"), and its class.
    fn parameter(&self, p: &Parameter) -> Result<(Expression, Class)> {
        let Some(n) = dollar_index(p) else {
            return unsupported("DuckDB parameter other than $n (a named parameter)");
        };
        let i = n as usize - 1;
        let Some(&param_type) = self.params.get(i) else {
            return unsupported("DuckDB parameter without a type");
        };
        let (to, class) = match param_type {
            DuckDbParamType::Varchar => (
                DataType::VarChar {
                    length: None,
                    parenthesized_length: false,
                },
                Class::Text,
            ),
            DuckDbParamType::TinyInt | DuckDbParamType::SmallInt | DuckDbParamType::Integer => (
                DataType::Int {
                    length: None,
                    integer_spelling: true,
                },
                Class::Int(Width::Narrow),
            ),
            DuckDbParamType::BigInt => (DataType::BigInt { length: None }, Class::Int(Width::Wide)),
            DuckDbParamType::Other => {
                return unsupported(
                    "DuckDB parameter of a type other than VARCHAR, TINYINT, SMALLINT, INTEGER \
                     or BIGINT",
                )
            }
        };
        self.used[i].set(true);
        let placeholder = Expression::Placeholder(Placeholder { index: Some(n) });
        Ok((cast(placeholder, to), class))
    }

    /// The schema and name, as DuckDB wrote them, of a table that is not a `WITH` name, if it
    /// is in the HANA catalog.
    fn hana_name<'n>(
        &'n self,
        catalog: Option<&'n str>,
        schema: Option<&'n str>,
        name: &'n str,
    ) -> Result<(&'n str, &'n str)> {
        let alias = key(self.catalog_alias);
        match (catalog, schema, self.default_schema) {
            (Some(c), Some(s), _) if key(c) == alias => Ok((s, name)),
            // `x.t` with `x` the catalog alias would be that catalog's default schema.
            (None, Some(s), Some(_)) if key(s) != alias => Ok((s, name)),
            (None, None, Some(default)) => Ok((default, name)),
            _ => unsupported("DuckDB table outside the HANA catalog"),
        }
    }
}

/// A column found by name: as written for HANA, its class, and the qualifier written.
type Found = (Expression, Class, String);

impl Scope<'_, '_> {
    /// A select-list item, appended to `items` with the name DuckDB gives its column (lower
    /// case) and its class, `*` and `t.*` expanded.
    fn item(&self, e: Expression, mode: Mode, items: &mut Vec<(Expression, Col)>) -> Result<()> {
        let (name, this) = match e {
            Expression::Star(star) => {
                if !plain_star(&star) {
                    return unsupported("DuckDB * with options");
                }
                let sources: Vec<&Source> = match &star.table {
                    None => self.sources.iter().collect(),
                    Some(t) => match self.source(&t.name) {
                        Some(s) => vec![s],
                        None => return unsupported("DuckDB t.* of a table not in scope"),
                    },
                };
                for s in sources {
                    for c in &s.columns {
                        let col = Col {
                            name: key(&c.name),
                            ..c.clone()
                        };
                        items.push((column(&s.qualifier, c), col));
                    }
                }
                return Ok(());
            }
            Expression::Alias(a) => {
                if !a.column_aliases.is_empty() {
                    return unsupported("DuckDB alias with a column list");
                }
                (Some(key(&a.alias.name)), a.this)
            }
            Expression::Column(c) => (Some(key(&c.name.name)), Expression::Column(c)),
            e => (None, e),
        };
        if matches!(unparen(&this), Expression::Literal(_) | Expression::Null(_)) {
            // DuckDB's and HANA's types of a bare literal differ (and HANA has no NULL type).
            return unsupported("DuckDB literal or NULL as a select-list item");
        }
        let bare_column = matches!(this, Expression::Column(_));
        let (e, class) = self.expr(this, Clause::Other)?;
        if !outputs(class) || (class == Class::Unknown && !bare_column) {
            return unsupported(format!("DuckDB select-list item of {class:?}"));
        }
        let name = match (name, mode) {
            (Some(name), _) => name,
            (None, Mode::Cte) => {
                return unsupported("DuckDB WITH query column without a name (alias it)")
            }
            (None, _) => String::new(),
        };
        items.push((
            e,
            Col {
                name,
                class,
                as_double: false,
            },
        ));
        Ok(())
    }

    /// `e`, an output column, with the `CAST(… AS DOUBLE)` of a HANA `DECIMAL` column removed
    /// where the output is that column's value unchanged: the column itself, `min` or `max` of
    /// it, and `coalesce` or `CASE` whose every result is that same value or `NULL` (HANA's
    /// result is then of the column's own type). HANA then returns the `DECIMAL`, which trex's
    /// scan converts to `DOUBLE` as it converts the column on the DuckDB path. With `grouped`,
    /// only inside `min` or `max`.
    fn bare_decimal(&self, e: &Expression, grouped: bool) -> Option<Expression> {
        crate::stack::grow(|| self.bare_decimal_at(e, grouped))
    }

    fn bare_decimal_at(&self, e: &Expression, grouped: bool) -> Option<Expression> {
        use Expression as E;
        match e {
            E::Cast(c) if !grouped && matches!(c.to, DataType::Double { .. }) => match &c.this {
                E::Column(col) if self.decimal_column(col) => Some(c.this.clone()),
                _ => None,
            },
            E::Paren(p) => self.bare_decimal(&p.this, grouped).map(paren),
            E::Min(a) => Some(E::Min(Box::new(agg(self.bare_decimal(&a.this, false)?)))),
            E::Max(a) => Some(E::Max(Box::new(agg(self.bare_decimal(&a.this, false)?)))),
            // A window's min or max: its argument as for min and max; not in a grouped query,
            // where the argument must be written as GROUP BY writes it.
            E::WindowFunction(w) if !grouped => {
                let this = match &w.this {
                    E::Min(a) => E::Min(Box::new(agg(self.bare_decimal(&a.this, false)?))),
                    E::Max(a) => E::Max(Box::new(agg(self.bare_decimal(&a.this, false)?))),
                    _ => return None,
                };
                Some(E::WindowFunction(Box::new(WindowFunction {
                    this,
                    ..(**w).clone()
                })))
            }
            E::Coalesce(f) => Some(E::Coalesce(Box::new(VarArgFunc {
                expressions: self.same_bare(f.expressions.iter(), grouped)?,
                original_name: None,
                inferred_type: None,
            }))),
            E::Case(c) => {
                let results = c.whens.iter().map(|(_, then)| then).chain(c.else_.as_ref());
                let mut bare = self.same_bare(results, grouped)?.into_iter();
                let mut out = (**c).clone();
                for (_, then) in &mut out.whens {
                    *then = bare.next()?;
                }
                if let Some(else_) = &mut out.else_ {
                    *else_ = bare.next()?;
                }
                Some(E::Case(Box::new(out)))
            }
            _ => None,
        }
    }

    /// `results` through [`Self::bare_decimal`], if each is `NULL` or one and the same bare
    /// value (at least once). Two different DECIMAL columns may be of different precision and
    /// scale, which HANA's result type may not hold.
    fn same_bare<'e>(
        &self,
        results: impl Iterator<Item = &'e Expression>,
        grouped: bool,
    ) -> Option<Vec<Expression>> {
        let mut value: Option<Expression> = None;
        let mut out = Vec::new();
        for r in results {
            if matches!(r, Expression::Null(_)) {
                out.push(r.clone());
                continue;
            }
            let bare = self.bare_decimal(r, grouped)?;
            match &value {
                None => value = Some(bare.clone()),
                Some(v) if *v == bare => {}
                Some(_) => return None,
            }
            out.push(bare);
        }
        value.map(|_| out)
    }

    /// Whether `c` is a HANA `DECIMAL` column (written `CAST(… AS DOUBLE)`, see [`class_of`])
    /// of this scope's tables or of those around it.
    fn decimal_column(&self, c: &Column) -> bool {
        crate::stack::grow(|| {
            let Some(t) = &c.table else {
                return false;
            };
            match self.sources.iter().find(|s| s.qualifier == t.name) {
                Some(s) => s
                    .columns
                    .iter()
                    .any(|col| col.as_double && col.name == c.name.name),
                None => self.outer.is_some_and(|o| o.decimal_column(c)),
            }
        })
    }

    fn source(&self, qualifier: &str) -> Option<&Source> {
        let k = key(qualifier);
        self.sources.iter().find(|s| s.key == k)
    }

    /// The column `name` of `table` (or of any table), in this scope or the ones around it.
    fn find(&self, table: Option<&str>, name: &str) -> Result<Option<Found>> {
        crate::stack::grow(|| self.find_at(table, name))
    }

    fn find_at(&self, table: Option<&str>, name: &str) -> Result<Option<Found>> {
        let in_source = |s: &Source| -> Result<Option<Found>> {
            let mut found = s.columns.iter().filter(|col| key(&col.name) == name);
            match (found.next(), found.next()) {
                (Some(col), None) => Ok(Some((
                    column(&s.qualifier, col),
                    col.class,
                    s.qualifier.clone(),
                ))),
                (None, _) => Ok(None),
                (Some(_), Some(_)) => unsupported("DuckDB column name ambiguous by case on HANA"),
            }
        };
        let hit = match table {
            Some(t) => match self.source(t) {
                Some(s) => match in_source(s)? {
                    Some(hit) => Some(hit),
                    None => return unsupported("DuckDB column unknown to HANA"),
                },
                None => None,
            },
            None => {
                let mut hit = None;
                for s in self.sources {
                    if let Some(e) = in_source(s)? {
                        if hit.is_some() {
                            return unsupported("DuckDB column in more than one table");
                        }
                        hit = Some(e);
                    }
                }
                hit
            }
        };
        if hit.is_some() {
            return Ok(hit);
        }
        let Some(outer) = self.outer else {
            return Ok(None);
        };
        let hit = outer.find(table, name)?;
        if let Some((_, _, qualifier)) = &hit {
            // HANA would resolve the qualifier to this query's table of that name.
            if self.sources.iter().any(|s| &s.qualifier == qualifier) {
                return unsupported("DuckDB outer column whose table name a subquery reuses");
            }
        }
        Ok(hit)
    }

    fn column(&self, c: Column, clause: Clause) -> Result<(Expression, Class)> {
        if c.join_mark {
            return unsupported("DuckDB (+) join marker");
        }
        let k = key(&c.name.name);
        if c.table.is_none() && clause != Clause::Other && self.aliases.contains(&k) {
            // A bare alias of `ORDER BY` or `GROUP BY` is read by `alias_item`. Here the name
            // is in an expression of `ORDER BY` or `GROUP BY`, or a bare `GROUP BY` name that is
            // a column too, where DuckDB reads a column of the query's own tables first. Which
            // `HAVING` reads on HANA is not verified.
            if clause == Clause::Having {
                return unsupported("DuckDB HAVING name of a select-list alias");
            }
            if !self.own_column(&k) {
                return unsupported(
                    "DuckDB GROUP BY or ORDER BY expression with a select-list alias",
                );
            }
        }
        match self.find(c.table.as_ref().map(|t| t.name.as_str()), &k)? {
            Some((e, class, _)) => Ok((e, class)),
            None => unsupported("DuckDB column unknown to HANA"),
        }
    }

    /// A condition (`WHERE`, `ON`, an operand of `AND`, `OR`, `NOT`).
    fn condition(&self, e: Expression) -> Result<Expression> {
        self.condition_in(e, Clause::Other)
    }

    fn condition_in(&self, e: Expression, clause: Clause) -> Result<Expression> {
        match self.expr(e, clause)? {
            (e, Class::Predicate) => Ok(e),
            _ => unsupported("DuckDB condition that is not a predicate"),
        }
    }

    /// Whether a table of this query (not one around it) has a column `name` ([`key`]).
    fn own_column(&self, name: &str) -> bool {
        self.sources
            .iter()
            .any(|s| s.columns.iter().any(|c| key(&c.name) == name))
    }

    /// The select item `e` names, where DuckDB reads `e` as it (see "Select-list aliases"): `e`
    /// a bare unqualified name that is a select-list alias, in `ORDER BY`, or in `GROUP BY`
    /// where no table of the query has a column of that name (DuckDB reads the column first).
    /// None where `e` is read as an expression.
    fn alias_item(&self, e: &Expression, clause: Clause) -> Result<Option<Expression>> {
        // DuckDB reads `(a)` as `a`.
        let Expression::Column(c) = unparen(e) else {
            return Ok(None);
        };
        let k = key(&c.name.name);
        if c.table.is_some() || c.join_mark || !self.aliases.contains(&k) {
            return Ok(None);
        }
        match clause {
            Clause::OrderBy => {}
            Clause::GroupBy if !self.own_column(&k) => {}
            _ => return Ok(None),
        }
        let mut named = self.items.iter().filter(|(name, _)| *name == k);
        let item = match (named.next(), named.next()) {
            (Some((_, item)), None) => item,
            _ => return unsupported("DuckDB select-list alias used for more than one item"),
        };
        let window = |e: &Expression| matches!(e, Expression::WindowFunction(_));
        let aggregate = |e: &Expression| {
            matches!(
                e,
                Expression::Count(_)
                    | Expression::Sum(_)
                    | Expression::Avg(_)
                    | Expression::Min(_)
                    | Expression::Max(_)
                    | Expression::WindowFunction(_)
                    | Expression::Select(_)
                    | Expression::Subquery(_)
            )
        };
        if item.contains(window) || (clause == Clause::GroupBy && item.contains(aggregate)) {
            return unsupported(
                "DuckDB GROUP BY or ORDER BY alias of an aggregate or window function",
            );
        }
        Ok(Some(item.clone()))
    }

    /// The expressions of a `GROUP BY`, as written for HANA, and whether all are [`exact`].
    fn group_by(&self, g: GroupBy) -> Result<(Vec<Expression>, bool)> {
        if g.all.is_some() || g.totals {
            return unsupported("DuckDB GROUP BY ALL");
        }
        let mut exprs = Vec::with_capacity(g.expressions.len());
        let mut all_exact = true;
        for e in g.expressions {
            if matches!(unparen(&e), Expression::Literal(_)) {
                return unsupported("DuckDB GROUP BY position");
            }
            if matches!(
                unparen(&e),
                Expression::Parameter(_) | Expression::Placeholder(_)
            ) {
                return unsupported(PARAMETER_KEY);
            }
            let (item, clause) = match self.alias_item(&e, Clause::GroupBy)? {
                Some(item) => (item, Clause::Other),
                None => (e, Clause::GroupBy),
            };
            if has_parameter(&item) {
                return unsupported(GROUP_BY_PARAMETER);
            }
            let (e, class) = self.expr(item, clause)?;
            if !orderable(class) {
                return unsupported(format!("DuckDB GROUP BY {class:?}"));
            }
            all_exact &= exact(class);
            exprs.push(e);
        }
        Ok((exprs, all_exact))
    }

    /// Whether `by` (expressions as written for HANA) holds every `GROUP BY` expression of this
    /// `SELECT`: no two of its rows are then equal in `by`, so an order by `by` is total. Not
    /// when a key is a `DOUBLE` or `REAL` ([`exact`]): a group of -0.0 and 0.0 may show either.
    fn total(&self, by: &[&Expression]) -> bool {
        self.keys
            .is_some_and(|keys| keys.iter().all(|k| by.contains(&k)))
    }

    /// An `ORDER BY` item, with DuckDB's `NULL` order written out.
    fn ordered(&self, ord: Ordered, clause: Clause) -> Result<Ordered> {
        if ord.with_fill.is_some() || ord.nulls_auto {
            return unsupported("DuckDB ORDER BY option");
        }
        if matches!(unparen(&ord.this), Expression::Literal(_)) {
            return unsupported("DuckDB ORDER BY position");
        }
        if matches!(
            unparen(&ord.this),
            Expression::Parameter(_) | Expression::Placeholder(_)
        ) {
            return unsupported(PARAMETER_KEY);
        }
        let (this, class) = self.expr(ord.this, clause)?;
        if !sortable(class) {
            return unsupported(format!("DuckDB ORDER BY {class:?}"));
        }
        let mut item = if ord.desc {
            Ordered::desc(this)
        } else {
            Ordered::asc(this)
        };
        // DuckDB's default: NULLs last in both directions.
        item.nulls_first = Some(ord.nulls_first.unwrap_or(false));
        Ok(item)
    }

    /// Two operands that compare alike.
    fn pair(&self, left: Expression, right: Expression, clause: Clause) -> Result<BinaryOp> {
        Ok(self.pair_classes(left, right, clause)?.0)
    }

    /// [`Self::pair`], and the operands' classes.
    fn pair_classes(
        &self,
        left: Expression,
        right: Expression,
        clause: Clause,
    ) -> Result<(BinaryOp, Class, Class)> {
        let (left, l) = self.expr(left, clause)?;
        let (right, r) = self.expr(right, clause)?;
        if !comparable(l, r) {
            return unsupported(format!(
                "DuckDB comparison of {l:?} and {r:?} (DuckDB and HANA convert differently)"
            ));
        }
        Ok((BinaryOp::new(left, right), l, r))
    }

    /// `=` or `<>`; with `upper` on a side, see "Case mapping".
    fn comparison(&self, op: BinaryOp, clause: Clause) -> Result<Box<BinaryOp>> {
        if case_mapped(&op.left) || case_mapped(&op.right) {
            // `upper` against a constant, or `upper($n)` against `upper` of other text.
            let constant = upper_constant(&op.left) || upper_constant(&op.right);
            let parameter =
                |a: &Expression, b: &Expression| upper_parameter(a).is_some() && case_mapped(b);
            if !constant && !parameter(&op.left, &op.right) && !parameter(&op.right, &op.left) {
                return unsupported(CASE_MAPPING);
            }
            return Ok(Box::new(BinaryOp::new(
                self.case_operand(op.left, clause)?,
                self.case_operand(op.right, clause)?,
            )));
        }
        Ok(Box::new(self.pair(op.left, op.right, clause)?))
    }

    /// An operand of a comparison of text with `upper` on a side (see "Case mapping"):
    /// `upper(s)` of text `s`, or text (`lower` is declined where [`Self::expr`] reads it).
    /// This is the only place `upper` is translated: with it, every text parameter of the
    /// statement must have an ASCII value (DuckDB and HANA map the case of non-ASCII text
    /// differently: `upper('ﬁ')`, `upper('ſ')`, `upper('ı')`, …), wherever the parameter is.
    fn case_operand(&self, e: Expression, clause: Clause) -> Result<Expression> {
        match e {
            Expression::Paren(p) => Ok(paren(self.case_operand(p.this, clause)?)),
            Expression::Upper(f) => {
                self.tr.upper.set(true);
                Ok(Expression::Upper(unary(
                    self.text(f.this, clause, "upper")?,
                )))
            }
            e => self.text(e, clause, "comparison with upper"),
        }
    }

    /// `<`, `<=`, `>` or `>=`: also ordered alike ([`inequality_ok`]).
    fn inequality(&self, op: BinaryOp, clause: Clause) -> Result<Box<BinaryOp>> {
        let (op, l, r) = self.pair_classes(op.left, op.right, clause)?;
        if !inequality_ok(&op.left, l, &op.right, r) {
            return unsupported(TEXT_ORDER);
        }
        Ok(Box::new(op))
    }

    fn logical(&self, op: BinaryOp, clause: Clause) -> Result<Box<BinaryOp>> {
        Ok(Box::new(BinaryOp::new(
            self.condition_in(op.left, clause)?,
            self.condition_in(op.right, clause)?,
        )))
    }

    /// An operand of `+`, `-`, `*`, `/`, `||` and of calls: not `NULL` or a predicate.
    fn operand(&self, e: Expression, clause: Clause) -> Result<(Expression, Class)> {
        let (e, class) = self.expr(e, clause)?;
        if !known(class) || class == Class::Null {
            return unsupported(format!("DuckDB operand of {class:?}"));
        }
        Ok((e, class))
    }

    /// `+`, `-` or `*`.
    fn arithmetic(&self, op: BinaryOp, clause: Clause) -> Result<(Box<BinaryOp>, Class)> {
        let (left, l) = self.operand(op.left, clause)?;
        let (right, r) = self.operand(op.right, clause)?;
        if [l, r].contains(&Class::Int(Width::Tiny)) {
            return unsupported(TINYINT);
        }
        let class = match (l, r) {
            (Class::Int(a), Class::Int(b)) if a == b || (computes(a) && computes(b)) => {
                Class::Int(a.max(b))
            }
            (Class::Double, Class::Double)
            | (Class::Double, Class::Int(Width::Narrow))
            | (Class::Int(Width::Narrow), Class::Double) => Class::Double,
            _ => return unsupported(format!("DuckDB arithmetic on {l:?} and {r:?}")),
        };
        Ok((Box::new(BinaryOp::new(left, right)), class))
    }

    /// The single operand of a call, which must be of a class `ok` accepts.
    fn arg(
        &self,
        e: Expression,
        clause: Clause,
        what: &str,
        ok: impl Fn(Class) -> bool,
    ) -> Result<(Expression, Class)> {
        let (e, class) = self.operand(e, clause)?;
        if !ok(class) {
            return unsupported(format!("DuckDB {what} of {class:?}"));
        }
        Ok((e, class))
    }

    fn text(&self, e: Expression, clause: Clause, what: &str) -> Result<Expression> {
        Ok(self.arg(e, clause, what, |c| c == Class::Text)?.0)
    }

    fn date(&self, e: Expression, clause: Clause, what: &str) -> Result<Expression> {
        Ok(self
            .arg(e, clause, what, |c| {
                matches!(c, Class::Date | Class::Midnight)
            })?
            .0)
    }

    /// A subquery (`IN`, `EXISTS`), seeing this scope's tables.
    fn subquery(&self, e: Expression, mode: Mode) -> Result<(Expression, Vec<Col>)> {
        let Expression::Select(s) = e else {
            return unsupported(format!("DuckDB {} as a subquery", e.variant_name()));
        };
        // The order of rows in IN or EXISTS is not read: an inner order is not needed.
        let (s, cols, _) = self.tr.select(parts(*s)?, self.ctes, mode, Some(self))?;
        Ok((Expression::Select(Box::new(s)), cols))
    }

    /// An expression as written for HANA, and its class. One level of the translation's
    /// recursion: on a new stack segment if little is left (see `stack.rs`), so the deepest
    /// statement polyglot's guard accepts translates on any thread.
    fn expr(&self, e: Expression, clause: Clause) -> Result<(Expression, Class)> {
        crate::stack::grow(|| self.expr_at(e, clause))
    }

    fn expr_at(&self, e: Expression, clause: Clause) -> Result<(Expression, Class)> {
        use Expression as E;
        match e {
            E::Column(c) => self.column(*c, clause),
            E::Literal(l) => match *l {
                // HANA reads a quoted literal as VARCHAR: ASCII only.
                Literal::String(s) if s.is_ascii() => {
                    Ok((E::Literal(Box::new(Literal::String(s))), Class::Text))
                }
                Literal::Number(n) if is_number(&n) => {
                    let class = if n.contains('.') {
                        Class::Decimal
                    } else {
                        Class::Int(Width::Narrow)
                    };
                    Ok((E::Literal(Box::new(Literal::Number(n))), class))
                }
                Literal::Date(d) if is_date(&d) => {
                    Ok((E::Literal(Box::new(Literal::Date(d))), Class::Date))
                }
                _ => unsupported("DuckDB literal outside INTEGER, 18 decimal digits or a DATE"),
            },
            E::Null(n) => Ok((E::Null(n), Class::Null)),
            E::Paren(p) => {
                let (this, class) = self.expr(p.this, clause)?;
                Ok((paren(this), class))
            }
            E::Eq(op) => predicate(E::Eq(self.comparison(*op, clause)?)),
            E::Neq(op) => predicate(E::Neq(self.comparison(*op, clause)?)),
            E::Lt(op) => predicate(E::Lt(self.inequality(*op, clause)?)),
            E::Lte(op) => predicate(E::Lte(self.inequality(*op, clause)?)),
            E::Gt(op) => predicate(E::Gt(self.inequality(*op, clause)?)),
            E::Gte(op) => predicate(E::Gte(self.inequality(*op, clause)?)),
            E::And(op) => predicate(E::And(self.logical(*op, clause)?)),
            E::Or(op) => predicate(E::Or(self.logical(*op, clause)?)),
            E::Not(op) => predicate(E::Not(Box::new(UnaryOp {
                this: self.condition_in(op.this, clause)?,
                inferred_type: None,
            }))),
            E::IsNull(n) => {
                let (this, class) = self.expr(n.this, clause)?;
                if class == Class::Predicate {
                    return unsupported("DuckDB IS NULL of a predicate");
                }
                predicate(E::IsNull(Box::new(IsNull {
                    this,
                    not: n.not,
                    postfix_form: false,
                })))
            }
            E::Between(b) => {
                if b.symmetric.is_some() {
                    return unsupported("DuckDB BETWEEN SYMMETRIC");
                }
                let (this, class) = self.expr(b.this, clause)?;
                let (low, l) = self.expr(b.low, clause)?;
                let (high, h) = self.expr(b.high, clause)?;
                if !comparable(class, l) || !comparable(class, h) {
                    return unsupported(format!("DuckDB BETWEEN of {class:?}, {l:?} and {h:?}"));
                }
                if !inequality_ok(&this, class, &low, l) || !inequality_ok(&this, class, &high, h) {
                    return unsupported(TEXT_ORDER);
                }
                predicate(E::Between(Box::new(Between {
                    this,
                    low,
                    high,
                    not: b.not,
                    symmetric: None,
                })))
            }
            E::In(i) => {
                let i = *i;
                if i.global || i.unnest.is_some() || i.is_field {
                    return unsupported("DuckDB IN option");
                }
                if case_mapped(&i.this) {
                    // `upper(s) [NOT] IN (…)` of constants (see "Case mapping").
                    let constant =
                        |e: &Expression| upper_constant(e) || upper_parameter(e).is_some();
                    if i.query.is_some()
                        || i.expressions.is_empty()
                        || !i.expressions.iter().all(constant)
                    {
                        return unsupported(CASE_MAPPING);
                    }
                    let this = self.case_operand(i.this, clause)?;
                    let expressions = i
                        .expressions
                        .into_iter()
                        .map(|e| self.case_operand(e, clause))
                        .collect::<Result<Vec<_>>>()?;
                    return predicate(E::In(Box::new(In {
                        this,
                        expressions,
                        query: None,
                        not: i.not,
                        global: false,
                        unnest: None,
                        is_field: false,
                    })));
                }
                let (this, class) = self.expr(i.this, clause)?;
                let mut expressions = Vec::with_capacity(i.expressions.len());
                for e in i.expressions {
                    let (e, c) = self.expr(e, clause)?;
                    if !comparable(class, c) {
                        return unsupported(format!("DuckDB IN of {class:?} and {c:?}"));
                    }
                    expressions.push(e);
                }
                let query = match i.query {
                    None => None,
                    Some(q) => {
                        let (q, cols) = self.subquery(q, Mode::In)?;
                        if !comparable(class, cols[0].class) {
                            return unsupported(format!(
                                "DuckDB IN of {class:?} and {:?}",
                                cols[0].class
                            ));
                        }
                        Some(q)
                    }
                };
                if query.is_some() != expressions.is_empty() {
                    return unsupported("DuckDB IN of a list and a query");
                }
                predicate(E::In(Box::new(In {
                    this,
                    expressions,
                    query,
                    not: i.not,
                    global: false,
                    unnest: None,
                    is_field: false,
                })))
            }
            E::Exists(x) => {
                let (this, _) = self.subquery(x.this, Mode::Exists)?;
                predicate(E::Exists(Box::new(Exists { this, not: x.not })))
            }
            E::Like(l) => predicate(E::Like(self.like(*l, clause)?)),
            E::Add(op) => {
                let (op, class) = self.arithmetic(*op, clause)?;
                Ok((E::Add(op), class))
            }
            E::Sub(op) => {
                let (op, class) = self.arithmetic(*op, clause)?;
                Ok((E::Sub(op), class))
            }
            E::Mul(op) => {
                let (op, class) = self.arithmetic(*op, clause)?;
                if class == Class::Double
                    && !positive_integer(&op.left)
                    && !positive_integer(&op.right)
                {
                    return unsupported(MULTIPLY);
                }
                Ok((E::Mul(op), class))
            }
            E::Div(op) => {
                let numeric = |c| matches!(c, Class::Int(_) | Class::Double);
                let (left, l) = self.arg(op.left, clause, "/", numeric)?;
                let (right, _) = self.arg(op.right, clause, "/", numeric)?;
                if !matches!(l, Class::Int(_)) || !positive_integer(&right) {
                    return unsupported(DIVIDE);
                }
                Ok((E::Div(Box::new(BinaryOp::new(left, right))), Class::Double))
            }
            E::Neg(op) => {
                let (this, class) = self.operand(op.this, clause)?;
                if class == Class::Int(Width::Tiny) {
                    return unsupported(TINYINT);
                }
                // A numeric literal is a DuckDB integer or `DECIMAL`: never -0.0.
                let literal = numeric_literal(&this);
                if matches!(class, Class::Double | Class::Decimal) && !literal {
                    return unsupported(NEGATIVE_ZERO);
                }
                if !matches!(class, Class::Int(_)) && !literal {
                    return unsupported(format!("DuckDB unary - of {class:?}"));
                }
                Ok((
                    E::Neg(Box::new(UnaryOp {
                        this,
                        inferred_type: None,
                    })),
                    class,
                ))
            }
            E::Case(c) => self.case(*c, clause),
            E::Coalesce(f) => {
                let mut args = Vec::with_capacity(f.expressions.len());
                let mut classes = Vec::with_capacity(f.expressions.len());
                for e in f.expressions {
                    let (e, c) = self.expr(e, clause)?;
                    args.push(e);
                    classes.push(c);
                }
                let Some(class) = unify(&classes) else {
                    return unsupported(format!("DuckDB coalesce of {classes:?}"));
                };
                Ok((
                    E::Coalesce(Box::new(VarArgFunc {
                        expressions: args,
                        original_name: None,
                        inferred_type: None,
                    })),
                    class,
                ))
            }
            E::Cast(c) => self.cast(*c, clause),
            E::Count(c) => self.count(*c, clause),
            E::Sum(a) => {
                let (this, _) = self.aggregate(
                    *a,
                    clause,
                    "sum",
                    |c| matches!(c, Class::Int(w) if computes(w)),
                )?;
                // DuckDB sums integers into a HUGEINT; HANA fails past BIGINT.
                let sum = E::Sum(Box::new(agg(this)));
                Ok((
                    cast(sum, DataType::BigInt { length: None }),
                    Class::Int(Width::Wide),
                ))
            }
            E::Avg(a) => {
                let (this, _) =
                    self.aggregate(*a, clause, "avg", |c| c == Class::Int(Width::Narrow))?;
                // DuckDB: the integer sum as a DOUBLE over the count as a DOUBLE.
                let sum = cast(E::Sum(Box::new(agg(this.clone()))), double_type());
                let count = cast(count_of(this), double_type());
                Ok((
                    paren(E::Div(Box::new(BinaryOp::new(sum, count)))),
                    Class::Double,
                ))
            }
            E::Min(a) => {
                let (this, class) = self.aggregate(*a, clause, "min", extremum)?;
                Ok((E::Min(Box::new(agg(this))), class))
            }
            E::Max(a) => {
                let (this, class) = self.aggregate(*a, clause, "max", extremum)?;
                Ok((E::Max(Box::new(agg(this))), class))
            }
            E::WindowFunction(w) => self.window(*w, clause),
            E::Trim(t) => {
                if t.characters.is_some()
                    || t.position != TrimPosition::Both
                    || t.position_explicit
                    || t.sql_standard_syntax
                {
                    return unsupported("DuckDB trim with characters or a side");
                }
                let this = self.text(t.this, clause, "trim")?;
                Ok((
                    E::Trim(Box::new(TrimFunc {
                        this,
                        characters: None,
                        position: TrimPosition::Both,
                        sql_standard_syntax: false,
                        position_explicit: false,
                        inferred_type: None,
                    })),
                    Class::Text,
                ))
            }
            E::Year(f) => Ok((
                E::Year(unary(self.date(f.this, clause, "year")?)),
                Class::Int(Width::Wide),
            )),
            E::Month(f) => Ok((
                E::Month(unary(self.date(f.this, clause, "month")?)),
                Class::Int(Width::Wide),
            )),
            E::Day(f) => Ok((
                E::Day(unary(self.date(f.this, clause, "day")?)),
                Class::Int(Width::Wide),
            )),
            E::Function(f) => self.function(*f, clause),
            E::Upper(_) | E::Lower(_) => unsupported(CASE_MAPPING),
            E::Parameter(p) => self.tr.parameter(&p),
            E::Placeholder(_) => unsupported(
                "DuckDB ? parameter (DuckDB numbers it by its place in the text; use $n)",
            ),
            other => unsupported(format!(
                "DuckDB {} expression (no verified HANA mapping)",
                other.variant_name()
            )),
        }
    }

    fn like(&self, l: LikeOp, clause: Clause) -> Result<Box<LikeOp>> {
        if l.escape.is_some() || l.quantifier.is_some() {
            return unsupported("DuckDB LIKE with ESCAPE or a quantifier");
        }
        // `_` is one character: a code point on DuckDB, possibly a UTF-16 unit on HANA. Whether
        // either engine reads `\` as an escape without `ESCAPE` is not verified.
        let pattern_ok = matches!(&l.right, Expression::Literal(p)
            if matches!(p.as_ref(), Literal::String(s) if !s.contains(['_', '\\'])));
        if !pattern_ok {
            return unsupported("DuckDB LIKE pattern other than a literal without _ or \\");
        }
        Ok(Box::new(LikeOp {
            left: self.text(l.left, clause, "LIKE")?,
            right: self.text(l.right, clause, "LIKE pattern")?,
            escape: None,
            quantifier: None,
            inferred_type: None,
        }))
    }

    fn case(&self, c: Case, clause: Clause) -> Result<(Expression, Class)> {
        crate::stack::grow(|| self.case_at(c, clause))
    }

    fn case_at(&self, c: Case, clause: Clause) -> Result<(Expression, Class)> {
        let operand = match c.operand {
            None => None,
            Some(o) => Some(self.expr(o, clause)?),
        };
        let mut whens = Vec::with_capacity(c.whens.len());
        let mut classes = Vec::with_capacity(c.whens.len() + 1);
        for (when, then) in c.whens {
            let when = match &operand {
                None => self.condition_in(when, clause)?,
                Some((_, class)) => {
                    let (when, w) = self.expr(when, clause)?;
                    if !comparable(*class, w) {
                        return unsupported(format!("DuckDB CASE of {class:?} WHEN {w:?}"));
                    }
                    when
                }
            };
            let (then, t) = self.expr(then, clause)?;
            classes.push(t);
            whens.push((when, then));
        }
        let else_ = match c.else_ {
            None => None,
            Some(e) => {
                let (e, class) = self.expr(e, clause)?;
                classes.push(class);
                Some(e)
            }
        };
        let Some(class) = unify(&classes) else {
            return unsupported(format!("DuckDB CASE results of {classes:?}"));
        };
        Ok((
            Expression::Case(Box::new(Case {
                operand: operand.map(|(e, _)| e),
                whens,
                else_,
                comments: Vec::new(),
                inferred_type: None,
            })),
            class,
        ))
    }

    fn cast(&self, c: Cast, clause: Clause) -> Result<(Expression, Class)> {
        if c.format.is_some() || c.default.is_some() {
            return unsupported("DuckDB CAST with a format or default");
        }
        // A `'yyyy-mm-dd'` literal as a DATE reads alike on both.
        if c.to == DataType::Date {
            if let Expression::Literal(l) = &c.this {
                if matches!(l.as_ref(), Literal::String(s) if is_date(s)) {
                    return Ok((cast(c.this, DataType::Date), Class::Date));
                }
            }
        }
        let (this, from) = self.operand(c.this, clause)?;
        use Class::{
            Date, DateText, Double, Int, Midnight, Real, SecondDateText, Text, TimeText,
            TimestampText,
        };
        let to_text = matches!(
            c.to,
            DataType::VarChar { .. } | DataType::Text | DataType::String { .. }
        );
        if to_text
            && matches!(
                from,
                Text | DateText | TimeText | SecondDateText | TimestampText
            )
        {
            // Already VARCHAR on DuckDB (HANA temporals as ISO text): no cast, and the class
            // stays, as HANA still holds the column's own type.
            return Ok((this, from));
        }
        let to = match (&c.to, from) {
            // An integer's or a DATE's text is short: NVARCHAR(5000) holds it.
            (
                DataType::VarChar { .. } | DataType::Text | DataType::String { .. },
                Int(_) | Date,
            ) => Text,
            (DataType::SmallInt { .. } | DataType::Int { .. }, Int(_)) => Int(Width::Narrow),
            (DataType::BigInt { .. }, Int(_)) => Int(Width::Wide),
            (DataType::Double { .. }, Int(_) | Double | Real) => Double,
            (DataType::Date, Date | Midnight | DateText | SecondDateText | TimestampText) => Date,
            _ => {
                return unsupported(format!(
                    "DuckDB CAST of {from:?} to {:?} (conversions differ)",
                    c.to
                ))
            }
        };
        Ok((cast(this, c.to), to))
    }

    fn count(&self, c: CountFunc, clause: Clause) -> Result<(Expression, Class)> {
        if c.filter.is_some() || c.ignore_nulls.is_some() {
            return unsupported("DuckDB count with FILTER or IGNORE NULLS");
        }
        let this = match (c.star, c.this) {
            (true, None) if !c.distinct => None,
            (false, Some(this)) => {
                let (this, class) = self.expr(this, clause)?;
                if class == Class::Predicate || (c.distinct && !orderable(class)) {
                    return unsupported(format!("DuckDB count of {class:?}"));
                }
                Some(this)
            }
            _ => return unsupported("DuckDB count form"),
        };
        Ok((
            Expression::Count(Box::new(CountFunc {
                this,
                star: c.star,
                distinct: c.distinct,
                filter: None,
                ignore_nulls: None,
                original_name: None,
                inferred_type: None,
            })),
            Class::Int(Width::Wide),
        ))
    }

    /// The argument of `sum`, `avg`, `min` or `max`, which must be of a class `ok` accepts.
    fn aggregate(
        &self,
        a: AggFunc,
        clause: Clause,
        what: &str,
        ok: impl Fn(Class) -> bool,
    ) -> Result<(Expression, Class)> {
        if !plain_agg(&a) {
            return unsupported(format!("DuckDB {what} with DISTINCT, FILTER or ORDER BY"));
        }
        self.arg(a.this, clause, what, ok)
    }

    /// A window function (see "Windows" in the module documentation).
    fn window(&self, w: WindowFunction, clause: Clause) -> Result<(Expression, Class)> {
        use Expression as E;
        let Over {
            window_name,
            partition_by,
            order_by,
            frame,
            alias,
        } = w.over;
        if w.keep.is_some() || window_name.is_some() || alias.is_some() {
            return unsupported("DuckDB window function with a named window or KEEP");
        }
        let mut partition = Vec::with_capacity(partition_by.len());
        for e in partition_by {
            // One value for the whole statement: one partition, as without it.
            if statement_constant(&e) {
                continue;
            }
            let (e, class) = self.expr(e, clause)?;
            if !orderable(class) {
                return unsupported(format!("DuckDB PARTITION BY {class:?}"));
            }
            partition.push(e);
        }
        let mut order = Vec::with_capacity(order_by.len());
        for ord in order_by {
            order.push(self.ordered(ord, clause)?);
        }
        let whole = match &frame {
            None => false,
            Some(f) => match frame_kind(f) {
                Some(whole) => whole,
                None => {
                    return unsupported(
                        "DuckDB window frame other than the default or the whole partition",
                    )
                }
            },
        };
        let ranking = matches!(w.this, E::RowNumber(_) | E::Rank(_) | E::DenseRank(_));
        if ranking && frame.is_some() {
            return unsupported("DuckDB window frame of a ranking function");
        }
        // An aggregate over the whole partition does not depend on the order.
        if whole {
            order.clear();
        }
        let over = |this: Expression| window_of(this, &partition, &order);
        let wide = Class::Int(Width::Wide);
        match w.this {
            E::RowNumber(r) => {
                let by: Vec<&Expression> = partition
                    .iter()
                    .chain(order.iter().map(|o| &o.this))
                    .collect();
                if !self.total(&by) {
                    // Rows equal in the order are numbered in any order, on either engine.
                    return unsupported(
                        "DuckDB row_number() whose order is not total (ties numbered in any order)",
                    );
                }
                Ok((over(E::RowNumber(r)), wide))
            }
            E::Rank(r) if r.order_by.is_none() && r.args.is_empty() && !order.is_empty() => {
                Ok((over(E::Rank(r)), wide))
            }
            E::DenseRank(d) if d.args.is_empty() && !order.is_empty() => {
                Ok((over(E::DenseRank(d)), wide))
            }
            E::Rank(_) | E::DenseRank(_) => {
                unsupported("DuckDB rank() or dense_rank() without ORDER BY or with arguments")
            }
            E::Count(c) => {
                if c.distinct {
                    return unsupported("DuckDB count(DISTINCT …) OVER (…)");
                }
                let (count, class) = self.count(*c, clause)?;
                Ok((over(count), class))
            }
            E::Sum(a) => {
                let (this, _) = self.aggregate(
                    *a,
                    clause,
                    "sum",
                    |c| matches!(c, Class::Int(w) if computes(w)),
                )?;
                // DuckDB sums integers into a HUGEINT; HANA fails past BIGINT.
                let sum = over(E::Sum(Box::new(agg(this))));
                Ok((cast(sum, DataType::BigInt { length: None }), wide))
            }
            E::Avg(a) => {
                let (this, _) =
                    self.aggregate(*a, clause, "avg", |c| c == Class::Int(Width::Narrow))?;
                // DuckDB: the integer sum as a DOUBLE over the count as a DOUBLE.
                let sum = cast(over(E::Sum(Box::new(agg(this.clone())))), double_type());
                let count = cast(over(count_of(this)), double_type());
                Ok((
                    paren(E::Div(Box::new(BinaryOp::new(sum, count)))),
                    Class::Double,
                ))
            }
            E::Min(a) => {
                let (this, class) = self.aggregate(*a, clause, "min", extremum)?;
                Ok((over(E::Min(Box::new(agg(this)))), class))
            }
            E::Max(a) => {
                let (this, class) = self.aggregate(*a, clause, "max", extremum)?;
                Ok((over(E::Max(Box::new(agg(this)))), class))
            }
            _ => unsupported(
                "DuckDB window function other than count, sum, avg, min, max, row_number, rank \
                 and dense_rank",
            ),
        }
    }

    /// A call polyglot reads as a plain function: `replace`, `date_trunc`, `date_diff`.
    fn function(
        &self,
        f: polyglot_sql::expressions::Function,
        clause: Clause,
    ) -> Result<(Expression, Class)> {
        let name = key(&f.name);
        if f.quoted || !f.qualified_name.is_empty() || f.distinct || f.no_parens {
            return unsupported(format!("DuckDB function {name}"));
        }
        let count = f.args.len();
        if name == "regexp_matches" && matches!(count, 2 | 3) {
            return self.regexp_matches(f.args, clause);
        }
        let mut args = f.args.into_iter();
        let mut next = || args.next().expect("argument count checked");
        let (args, class) = match (name.as_str(), count) {
            ("date_trunc" | "datetrunc", 2) => {
                let unit = unit_literal(next())?;
                let d = self.date(next(), clause, "date_trunc")?;
                (vec![unit, d], Class::Midnight)
            }
            ("date_diff" | "datediff", 3) => {
                let unit = unit_literal(next())?;
                let a = self.date(next(), clause, "date_diff")?;
                let b = self.date(next(), clause, "date_diff")?;
                (vec![unit, a, b], Class::Int(Width::Wide))
            }
            _ => return unsupported(format!("DuckDB function {name} (no verified HANA mapping)")),
        };
        Ok((
            Expression::Function(Box::new(polyglot_sql::expressions::Function::new(
                name, args,
            ))),
            class,
        ))
    }
}

impl Scope<'_, '_> {
    /// `regexp_matches(s, pattern[, options])` as `s LIKE_REGEXPR pattern [FLAG 'i']`: see
    /// "Regular expressions".
    fn regexp_matches(&self, args: Vec<Expression>, clause: Clause) -> Result<(Expression, Class)> {
        let mut args = args.into_iter();
        let this = self.text(
            args.next().expect("two or three arguments"),
            clause,
            "regexp_matches",
        )?;
        let pattern = args.next().expect("two or three arguments");
        let case_insensitive = match args.next() {
            None => false,
            Some(Expression::Literal(l)) => match l.as_ref() {
                Literal::String(o) if o == "c" => false,
                Literal::String(o) if o == "i" => true,
                _ => return unsupported("DuckDB regexp_matches options other than 'c' or 'i'"),
            },
            Some(_) => return unsupported("DuckDB regexp_matches options other than 'c' or 'i'"),
        };
        let portable = matches!(&pattern, Expression::Literal(l)
            if matches!(l.as_ref(), Literal::String(p) if portable_regex(p)));
        if !portable {
            return unsupported(
                "DuckDB regexp_matches pattern other than a literal of the portable subset",
            );
        }
        predicate(Expression::RegexpLike(Box::new(RegexpFunc {
            options: Some(RegexOptions {
                source_dialect: Some(DialectType::HANA),
                source_name: "LIKE_REGEXPR".to_string(),
                negated: false,
                start: None,
                occurrence: None,
                flags: None,
                position_after: None,
            }),
            this,
            pattern,
            flags: case_insensitive.then(|| Expression::string("i")),
        })))
    }
}

/// Whether `pattern` is in the subset RE2 (DuckDB's `regexp_matches`) and PCRE (HANA's
/// `LIKE_REGEXPR`) match alike, on any text and with or without case-insensitivity (see
/// "Regular expressions"): ASCII only; literal characters (letters, digits, space and
/// ``!"#%&',-/:;<=>@_`~``); a metacharacter escaped with `\`; `^`; `|`; groups `(…)` (not
/// `(?…)`); bracket expressions of letters, digits and ranges within lower case letters, upper
/// case letters or digits (not negated); `*`, `+`, `?`, `{m}`, `{m,}`, `{m,n}` (at most
/// [`MAX_REPEAT`]) after a character or bracket expression, not after a group. At most one
/// unbounded quantifier (`*`, `+`, `{m,}`), counted repeats of at most [`MAX_REPEATS`] in all,
/// and at most [`MAX_PATTERN`] characters: RE2 is linear, but HANA's PCRE backtracks (nested
/// or adjacent unbounded repeats can take exponential time or hit its match limit) and RE2
/// limits its program size. Not `.` or a negated bracket expression (a character outside the
/// BMP is one code point on DuckDB and two UTF-16 units on HANA), `$` (HANA's also matches
/// before a final newline), other escapes (`\d`, `\b`, `\p{…}`, backreferences), lookaround,
/// inline options, and lazy (`*?`) or possessive (`*+`) quantifiers.
fn portable_regex(pattern: &str) -> bool {
    #[derive(PartialEq, Clone, Copy)]
    enum Prev {
        /// The start of the pattern, a group or an alternative.
        Start,
        /// `^`.
        Anchor,
        /// A character or bracket expression.
        Atom,
        /// A group.
        Group,
        /// A quantifier.
        Quantifier,
    }
    const META: &[u8] = b".^$|?*+()[]{}\\";
    const LITERAL: &[u8] = b" !\"#%&',-/:;<=>@_`~";
    if !pattern.is_ascii() || pattern.len() > MAX_PATTERN {
        return false;
    }
    let mut unbounded = 0;
    let mut repeats = 0;
    let b = pattern.as_bytes();
    let mut prev = Prev::Start;
    let mut depth = 0usize;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        prev = match c {
            b'\\' => match b.get(i + 1) {
                Some(n) if META.contains(n) => {
                    i += 1;
                    Prev::Atom
                }
                _ => return false,
            },
            b'^' => Prev::Anchor,
            b'|' => Prev::Start,
            b'(' => {
                if b.get(i + 1) == Some(&b'?') {
                    return false;
                }
                depth += 1;
                Prev::Start
            }
            b')' => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
                Prev::Group
            }
            b'[' => {
                let Some(len) = bracket(&b[i + 1..]) else {
                    return false;
                };
                i += len + 1;
                Prev::Atom
            }
            b'?' if prev == Prev::Atom => Prev::Quantifier,
            b'*' | b'+' if prev == Prev::Atom => {
                unbounded += 1;
                Prev::Quantifier
            }
            b'{' if prev == Prev::Atom => {
                let Some((len, max)) = bound(&b[i + 1..]) else {
                    return false;
                };
                match max {
                    None => unbounded += 1,
                    Some(n) => repeats += n,
                }
                i += len + 1;
                Prev::Quantifier
            }
            c if c.is_ascii_alphanumeric() || LITERAL.contains(&c) => Prev::Atom,
            _ => return false,
        };
        i += 1;
    }
    depth == 0 && unbounded <= 1 && repeats <= MAX_REPEATS
}

/// The longest pattern [`portable_regex`] takes, in characters.
const MAX_PATTERN: usize = 256;
/// The largest count of a `{m}`, `{m,}` or `{m,n}`.
const MAX_REPEAT: u32 = 100;
/// The most counted repeats (each bound's largest count) of one pattern.
const MAX_REPEATS: u32 = 1000;

/// The length of a bracket expression's items and its closing `]` (`b` starts after the `[`):
/// letters, digits and ranges within one of `a-z`, `A-Z`, `0-9`; None for anything else.
fn bracket(b: &[u8]) -> Option<usize> {
    let kind = |c: u8| {
        if c.is_ascii_lowercase() {
            Some(0)
        } else if c.is_ascii_uppercase() {
            Some(1)
        } else if c.is_ascii_digit() {
            Some(2)
        } else {
            None
        }
    };
    let mut i = 0;
    loop {
        let c = *b.get(i)?;
        if c == b']' {
            return (i > 0).then_some(i);
        }
        let k = kind(c)?;
        if b.get(i + 1) == Some(&b'-') {
            let hi = *b.get(i + 2)?;
            if kind(hi) != Some(k) || hi < c {
                return None;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
}

/// The length of a bound's `m`, `m,` or `m,n` and its closing `}` (`b` starts after the `{`),
/// `m <= n <= MAX_REPEAT`, and its largest count (None for `m,`); None for anything else.
fn bound(b: &[u8]) -> Option<(usize, Option<u32>)> {
    let len = b.iter().position(|&c| c == b'}')?;
    let text = std::str::from_utf8(&b[..len]).ok()?;
    let count = |s: &str| -> Option<u32> {
        if s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        s.parse::<u32>().ok().filter(|&n| n <= MAX_REPEAT)
    };
    match text.split_once(',') {
        None => count(text).map(|m| (len, Some(m))),
        Some((m, "")) => count(m).map(|_| (len, None)),
        Some((m, n)) => {
            let (m, n) = (count(m)?, count(n)?);
            (m <= n).then_some((len, Some(n)))
        }
    }
}

/// A date part (`'year'`, …): a string literal, checked by the polyglot rewrite.
fn unit_literal(e: Expression) -> Result<Expression> {
    match &e {
        Expression::Literal(l) if matches!(l.as_ref(), Literal::String(_)) => Ok(e),
        _ => unsupported("DuckDB date part other than a string literal"),
    }
}

fn unary(this: Expression) -> Box<UnaryFunc> {
    Box::new(UnaryFunc {
        this,
        original_name: None,
        inferred_type: None,
    })
}

fn agg(this: Expression) -> AggFunc {
    AggFunc {
        this,
        distinct: false,
        filter: None,
        order_by: Vec::new(),
        name: None,
        ignore_nulls: None,
        having_max: None,
        limit: None,
        inferred_type: None,
    }
}

/// `count(this)`.
fn count_of(this: Expression) -> Expression {
    Expression::Count(Box::new(CountFunc {
        this: Some(this),
        star: false,
        distinct: false,
        filter: None,
        ignore_nulls: None,
        original_name: None,
        inferred_type: None,
    }))
}

/// `this OVER (PARTITION BY partition ORDER BY order)`, with the default frame.
fn window_of(this: Expression, partition: &[Expression], order: &[Ordered]) -> Expression {
    Expression::WindowFunction(Box::new(WindowFunction {
        this,
        over: Over {
            window_name: None,
            partition_by: partition.to_vec(),
            order_by: order.to_vec(),
            frame: None,
            alias: None,
        },
        keep: None,
        inferred_type: None,
    }))
}

/// A window frame DuckDB and HANA read alike: `Some(false)` for the default frame (`RANGE
/// BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW`: the rows up to the last of the current row's
/// peers), `Some(true)` for the whole partition (`ROWS` or `RANGE BETWEEN UNBOUNDED PRECEDING
/// AND UNBOUNDED FOLLOWING`), else None. A `ROWS` frame ending at the current row depends on
/// the order of peers, which neither engine defines.
fn frame_kind(f: &WindowFrame) -> Option<bool> {
    use WindowFrameBound::{CurrentRow, UnboundedFollowing, UnboundedPreceding};
    if f.exclude.is_some() || f.start != UnboundedPreceding {
        return None;
    }
    match (f.kind, &f.end) {
        (WindowFrameKind::Rows | WindowFrameKind::Range, Some(UnboundedFollowing)) => Some(true),
        (WindowFrameKind::Range, None | Some(CurrentRow)) => Some(false),
        _ => None,
    }
}

/// Whether `e` has one value for the whole statement (`current_user`), on DuckDB.
fn statement_constant(e: &Expression) -> bool {
    match e {
        Expression::CurrentUser(u) => u.this.is_none(),
        Expression::Function(f) => {
            f.args.is_empty()
                && f.qualified_name.is_empty()
                && !f.quoted
                && f.name.eq_ignore_ascii_case("current_user")
        }
        _ => false,
    }
}

/// A predicate's translation.
fn predicate(e: Expression) -> Result<(Expression, Class)> {
    Ok((e, Class::Predicate))
}

/// A number literal of the same type on DuckDB and HANA: an integer within `INTEGER`
/// (DuckDB's type for it; a larger one is `BIGINT` or `HUGEINT`), or a decimal of at most 18
/// digits (DuckDB's widest `DECIMAL` of 64 bits).
fn is_number(n: &str) -> bool {
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    match n.split_once('.') {
        None => !n.is_empty() && digits(n) && n.parse::<i32>().is_ok(),
        Some((int, frac)) => {
            let int = int.trim_start_matches('0');
            n != "." && digits(int) && digits(frac) && int.len() + frac.len() <= 18
        }
    }
}

/// A date as `yyyy-mm-dd`, which DuckDB and HANA read alike.
fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            _ => c.is_ascii_digit(),
        })
        && matches!(s[5..7].parse::<u32>(), Ok(1..=12))
        && matches!(s[8..10].parse::<u32>(), Ok(1..=31))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_regexes() {
        for p in [
            "",
            "diab",
            "x' OR '1'='1",
            "^a|b",
            "(dia|sug)b?",
            "()",
            "a|",
            "[0-9]+",
            "[a-cx-zA-Z0-9]{2,3}",
            "a{2}b{1,}",
            "a\\.b\\$\\^\\(\\)\\[\\]\\{\\}\\*\\+\\?\\|\\\\",
            "a{100}b{0,100}",
            "^[a-z]+[0-9]{1,3}",
            "-_ !\"#%&,/:;<=>@`~",
        ] {
            assert!(portable_regex(p), "{p}");
        }
        for p in [
            ".",
            "a$",
            "[^a]",
            "\\d",
            "\\w",
            "\\b",
            "\\1",
            "\\p{L}",
            "\\-",
            "(?:a)",
            "(?=a)",
            "(?i)a",
            "ä",
            "😀",
            "a*?",
            "a*+",
            "a**",
            "*a",
            "^*",
            "|*",
            "(*)",
            "(a){2}",
            "(a+)*",
            "(a)*",
            "(ab)+",
            "(a)?",
            "a+b*",
            "a*|b+",
            "a{2,}b+",
            "a{101}",
            "a{1,101}",
            "a{100}a{100}a{100}a{100}a{100}a{100}a{100}a{100}a{100}a{100}a{1}",
            "a{256}",
            "a{3,2}",
            "a{,2}",
            "a{x}",
            "a{2",
            "[a-Z]",
            "[z-a]",
            "[a-]",
            "[-a]",
            "[]",
            "[]a]",
            "[a",
            "[[:alpha:]]",
            "[\\d]",
            "[ ]",
            "(a",
            "a)",
            "]",
            "}",
            "\t",
        ] {
            assert!(!portable_regex(p), "{p}");
        }
        assert!(portable_regex(&"a".repeat(256)));
        assert!(!portable_regex(&"a".repeat(257)));
    }

    #[test]
    fn number_literals() {
        for n in [
            "1",
            "2147483647",
            "10.5",
            ".5",
            "5.",
            "0.000000000000000001",
            "1234567890.12345678",
        ] {
            assert!(is_number(n), "{n}");
        }
        for n in [
            "",
            ".",
            "2147483648",
            "99999999999",
            "1e10",
            "0x10",
            "1_000",
            "1.2.3",
            "-1",
            "1234567890.123456789",
        ] {
            assert!(!is_number(n), "{n}");
        }
    }

    #[test]
    fn date_literals() {
        assert!(is_date("2020-01-31"));
        for s in [
            "2020-1-1",
            "2020-13-01",
            "2020-01-00",
            "20200101",
            "2020-01-01 10:00",
        ] {
            assert!(!is_date(s), "{s}");
        }
    }

    #[test]
    fn classes() {
        assert_eq!(class_of("NVARCHAR"), (Class::Text, false));
        assert_eq!(class_of("integer"), (Class::Int(Width::Narrow), false));
        assert_eq!(class_of("TINYINT"), (Class::Int(Width::Tiny), false));
        assert_eq!(class_of("SMALLINT"), (Class::Int(Width::Narrow), false));
        assert!(comparable(
            Class::Int(Width::Tiny),
            Class::Int(Width::Narrow)
        ));
        assert!(comparable(Class::Double, Class::Int(Width::Tiny)));
        assert_eq!(
            unify(&[Class::Int(Width::Tiny), Class::Int(Width::Narrow)]),
            None
        );
        assert_eq!(
            unify(&[
                Class::Int(Width::Tiny),
                Class::Null,
                Class::Int(Width::Tiny)
            ]),
            Some(Class::Int(Width::Tiny))
        );
        assert_eq!(class_of("BIGINT"), (Class::Int(Width::Wide), false));
        assert_eq!(class_of("DECIMAL"), (Class::Double, true));
        assert_eq!(class_of("REAL"), (Class::Real, false));
        assert_eq!(class_of("ALPHANUM").0, Class::Unknown);
        assert_eq!(class_of("CHAR").0, Class::Unknown);
        assert_eq!(class_of("DATE").0, Class::DateText);
        assert_eq!(class_of("TIME").0, Class::TimeText);
        assert!(comparable(Class::Int(Width::Wide), Class::Null));
        assert!(comparable(Class::Int(Width::Wide), Class::Decimal));
        assert!(comparable(Class::Double, Class::Int(Width::Narrow)));
        assert!(!comparable(Class::Double, Class::Int(Width::Wide)));
        assert!(!comparable(Class::Double, Class::Decimal));
        assert!(!comparable(Class::Real, Class::Double));
        assert!(comparable(Class::Real, Class::Real));
        assert!(!comparable(Class::Text, Class::Int(Width::Narrow)));
        assert!(!comparable(Class::DateText, Class::TimeText));
        assert!(!comparable(Class::DateText, Class::Date));
        assert!(!comparable(Class::DateText, Class::Text));
        assert!(!comparable(Class::Unknown, Class::Unknown));
        assert!(!comparable(Class::Predicate, Class::Predicate));
        assert!(!comparable(Class::Null, Class::Predicate));
        assert!(comparable(Class::Boolean, Class::Boolean));
        assert_eq!(
            unify(&[
                Class::Int(Width::Narrow),
                Class::Null,
                Class::Int(Width::Wide)
            ]),
            Some(Class::Int(Width::Wide))
        );
        assert_eq!(unify(&[Class::Int(Width::Narrow), Class::Decimal]), None);
        assert_eq!(unify(&[Class::Null]), Some(Class::Null));
        assert!(comparable(Class::Midnight, Class::Date));
        assert!(comparable(Class::Midnight, Class::Midnight));
        assert!(!comparable(Class::Midnight, Class::DateText));
        assert_eq!(unify(&[Class::Date, Class::Date]), Some(Class::Date));
        assert_eq!(
            unify(&[Class::Date, Class::Midnight]),
            Some(Class::Midnight)
        );
    }
}
