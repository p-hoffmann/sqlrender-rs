# @sqlrender-rs/wasm

`sqlrender-core` as WebAssembly, for Deno and Node (not tested in browsers). The package name is
provisional.

```ts
import { translate, SqlRenderError } from "./index.js";

translate("SELECT TOP 10 * FROM t;", "postgresql"); // "SELECT * FROM t LIMIT 10;"
```

`translate(sql, target, options?)` takes `{ tempEmulationSchema?, sessionId? }` and throws
`SqlRenderError` with `kind` (the core error kind, or `TooDeep` / `InvalidOption` /
`InstanceUnusable`) and, when the core names one, `construct`. `supportedDialects()` lists the
targets.

The module is loaded with `fetch`, so no file permission is needed when the package is imported
over https; a local copy under Deno needs `--allow-read`.

## Nesting limits

WebAssembly cannot grow its stack as the native build does, and the runtime runs the module on
the host's call stack (about 1 MB in V8). Statements that could exhaust it are refused with kind
`TooDeep` before they run: parentheses plus `CASE` blocks nested deeper than 200 levels (a
sub-query level counts 25, so 8 nested sub-queries), or more than 100 `UNION` / `INTERSECT` / `EXCEPT` / `MINUS` operators.

If a statement overflows the call stack anyway, the call throws `TooDeep` and the instance is
marked unusable: the overflow can leave its stack pointer and allocator state inconsistent, so it
is never used again. A fresh instance is prepared at once and takes over on the next call once it
is ready (normally within milliseconds). A call made before that throws `InstanceUnusable`; retry
it, or `await reinitialize()` first.

## Build

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
bindings/wasm/build.sh
deno test --allow-read bindings/wasm/test
```

`build.sh` writes the package to `bindings/wasm/pkg`.
