# @sqlrender-rs/wasm

`sqlrender-core` as WebAssembly, for Deno and Node (not tested in browsers). The package name is
provisional.

```ts
import { translate, SqlRenderError } from "./index.js";

translate("SELECT TOP 10 * FROM t;", "postgresql"); // "SELECT * FROM t LIMIT 10;"
```

`translate(sql, target, options?)` takes `{ tempEmulationSchema?, sessionId? }`.
`translateFrom(sql, source, target, options?)` reads `"sql server"` (OHDSI, as `translate`) or
`"hana"` (`"duckdb"`, `"postgresql"` and `"oracle"` are valid sources too, but throw `Unsupported`:
their translations are Exact, through `translateBetween`) and also takes `schemaPlaceholders` (`{ SCHEMA: "cdm" }` for `$$SCHEMA$$`),
`paramStyle` (`"question"` | `"dollar"`) and `paramTypes` (`"text"` | `"number"` | `"date"` |
`"timestamp"` | `"binary"`, per `?` in order; a `"binary"` value such as a Node `Buffer` is
never cast); a wrong value, an unknown option name or a `Map` for `schemaPlaceholders` throws
`InvalidOption`. A HANA construct with no
verified translation throws kind `Unsupported` with `construct`. Both throw
`SqlRenderError` with `kind` (the core error kind, or `TooDeep` / `InvalidOption` /
`InstanceUnusable` / `Unsupported`) and, when the core names one, `construct`. `supportedDialects()` lists the
targets.

`translateBetween(sql, from, to, options?)` is the any-to-any call: `from` and `to` are engine names
(`"sql server"`, `"hana"`, `"duckdb"`, `"postgresql"`, ...). It takes the options above and
`mode` (`"compatible"` by default, which is `translate` for OHDSI SQL input; `"preserving"`;
`"exact"`, which needs `catalog`: `[{ schema, table, column, type, sourceType? }]`, with
`sourceType` a neutral type name such as `"int32"` or `"decimal(10,2)"`), `catalogAlias` / `defaultSchema` (how the source's table names reach the catalog), `params` (neutral
types of the positional parameters), `output` (`"positional"` | `"asWritten"`) and `fallback`
(`"decline"` | `"preserving"`). It returns `{ statements, terminated, binds, columns, mode,
admits }` (`admits`: `[{ type, used, ascii, maxTextUnits }]`, what the parameters' values must
be for an `"exact"` translation to hold). No parameter value is ever passed in or returned, and
errors are the same `SqlRenderError`s.

HANA is read for `postgresql`, `duckdb` and `trexdb`, the targets whose mappings are verified
against HANA; every other target throws `Unsupported` (construct `HANA input …`), as do `MERGE`
and `UPDATE … FROM`. `UPSERT` throws `Unsupported`: its key columns cannot be passed here yet.
Known differences from HANA on the verified targets (the full list is in the module docs of
`sqlrender-core`'s `ast::hana_dialect`): `CONTAINS(…, FUZZY(…))` is a case-insensitive substring
match (e.g. `'cat'` with `FUZZY(0.8)` finds rows HANA does not), also on a derived column, which
HANA rejects; `LIKE_REGEXPR` treats newlines for `.` and `$` as the target's regex engine does;
`LIKE` on PostgreSQL reads `\` as an escape character (not probed on HANA); `CURRENT_USER` is
the target's user; `CURRENT_TIMESTAMP` is in the session's time zone, not HANA's server time;
`CAST('10.9' AS INT)` truncates where HANA may raise an error; a number written as text keeps the
target's digits (HANA writes `TO_VARCHAR(7 / 2)` as `3.500000`, `FLOOR(2.7) || ''` as `2.0`); a
TIMESTAMP column as text lacks HANA's seven fractional digits; `ROUND` of a DOUBLE table column
rounds a tie to even on PostgreSQL; a quoted user function named like a target built-in (DuckDB
`"Md5"`) calls the built-in.

The module is loaded with `fetch`, so no file permission is needed when the package is imported
over https; a local copy under Deno needs `--allow-read`.

## Nesting limits

WebAssembly cannot grow its stack as the native build does, and the runtime runs the module on
the host's call stack (about 1 MB in V8). Statements that could exhaust it are refused with kind
`TooDeep` before they run: parentheses plus `CASE` blocks nested deeper than 200 levels (a
sub-query level counts 25, so 8 nested sub-queries), or more than 100 `UNION` / `INTERSECT` / `EXCEPT` / `MINUS` operators. The native build accepts 4096 set-operation terms, so OHDSI chains of 513 terms are refused here. The limits apply to `translateFrom` too.

If a statement overflows the call stack anyway, the call throws `TooDeep` and the instance is
marked unusable: the overflow can leave its stack pointer and allocator state inconsistent, so it
is never used again. Any other trap (`WebAssembly.RuntimeError`, such as a Rust panic, which
aborts on WebAssembly) throws kind `Engine` and is handled the same way. A fresh instance is prepared at once and takes over on the next call once it
is ready (normally within milliseconds). A call made before that throws `InstanceUnusable`; retry
it, or `await reinitialize()` first: a tight synchronous retry loop never lets the replacement finish, so it must `await reinitialize()`. `supportedDialects()` can throw `InstanceUnusable` in that window too. If preparing the replacement fails, the next call or `reinitialize()` tries again.

## Build

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
bindings/wasm/build.sh
deno test --allow-read bindings/wasm/test
```

`build.sh` writes the package to `bindings/wasm/pkg`.
