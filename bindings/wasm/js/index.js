// Loads the WebAssembly module synchronously (Deno or Node), then wraps the raw export so
// failures are thrown as SqlRenderError.
import { initSync, supportedDialects, translateRaw } from "./sqlrender_wasm.js";

const wasmUrl = new URL("./sqlrender_wasm_bg.wasm", import.meta.url);
let bytes;
if (typeof Deno !== "undefined") {
  bytes = Deno.readFileSync(wasmUrl);
} else {
  const { readFileSync } = await import("node:fs");
  bytes = readFileSync(wasmUrl);
}
initSync({ module: bytes });

export class SqlRenderError extends Error {
  constructor({ kind, message, construct }) {
    super(message);
    this.name = "SqlRenderError";
    this.kind = kind;
    if (construct !== undefined) this.construct = construct;
  }
}

export function translate(sql, target, options) {
  try {
    return translateRaw(sql, target, options);
  } catch (e) {
    if (e && typeof e === "object" && typeof e.kind === "string") {
      throw new SqlRenderError(e);
    }
    // A call stack overflow in the module: the nesting limit should have refused the statement.
    if (e instanceof RangeError) {
      throw new SqlRenderError({ kind: "TooDeep", message: String(e.message) });
    }
    throw e;
  }
}

export { supportedDialects };
