# @sqlrender-rs/wasm

`sqlrender-core` as WebAssembly, for Deno, Node and browsers. The package name is provisional.

```ts
import { translate, SqlRenderError } from "./index.js";

translate("SELECT TOP 10 * FROM t;", "postgresql"); // "SELECT * FROM t LIMIT 10;"
```

`translate(sql, target, options?)` takes `{ tempEmulationSchema?, sessionId? }` and throws
`SqlRenderError` with `kind` (the core error kind, or `TooDeep` / `InvalidOption`) and, when the
core names one, `construct`.

WebAssembly cannot grow its stack as the native build does, so statements whose parentheses and
`CASE` blocks nest deeper than 200 levels are refused with kind `TooDeep`.

## Build

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
bindings/wasm/build.sh
deno test --allow-read bindings/wasm/test
```

`build.sh` writes the package to `bindings/wasm/pkg`.
