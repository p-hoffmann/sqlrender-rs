import {
  SqlRenderError,
  supportedDialects,
  translate,
} from "../pkg/index.js";

function assert(cond: unknown, msg: string): asserts cond {
  if (!cond) throw new Error(msg);
}

const SQL = "SELECT TOP 10 * FROM my_table WHERE a = b;";

Deno.test("every supported target translates an OHDSI statement", () => {
  const targets = supportedDialects();
  assert(targets.length === 17, `expected 17 targets, got ${targets.length}`);
  for (const target of targets) {
    const out = translate(SQL, target);
    assert(typeof out === "string" && out.length > 0, `${target}: empty result`);
    assert(out.includes("10"), `${target}: ${out}`);
  }
});

Deno.test("known outputs", () => {
  const eq = (target: string, want: string) => {
    const got = translate(SQL, target);
    assert(got === want, `${target}: ${got}`);
  };
  eq("postgresql", "SELECT * FROM my_table WHERE a = b LIMIT 10;");
  eq("duckdb", "SELECT * FROM my_table WHERE a = b LIMIT 10;");
  eq("oracle", "SELECT * FROM my_table WHERE a = b FETCH FIRST 10 ROWS ONLY;");
});

Deno.test("temp emulation schema and session id", () => {
  const out = translate("CREATE TABLE #t (a INT);", "oracle", {
    tempEmulationSchema: "scratch",
    sessionId: "abcdefgh",
  });
  assert(out.includes("scratch.abcdefgh"), out);
});

Deno.test("errors are SqlRenderError with a kind", () => {
  try {
    translate(SQL, "nosuchdialect");
  } catch (e) {
    assert(e instanceof SqlRenderError, `not a SqlRenderError: ${e}`);
    assert(e.kind === "UnknownDialect", e.kind);
    return;
  }
  throw new Error("expected an error");
});

Deno.test("invalid options are rejected", () => {
  try {
    // deno-lint-ignore no-explicit-any
    translate(SQL, "postgresql", { sessionId: 5 } as any);
  } catch (e) {
    assert(e instanceof SqlRenderError && e.kind === "InvalidOption", `${e}`);
    return;
  }
  throw new Error("expected an error");
});

const caseNest = (n: number) => {
  let s = "1";
  for (let i = 0; i < n; i++) s = `CASE WHEN a = 1 THEN ${s} ELSE 0 END`;
  return `SELECT ${s} FROM t;`;
};
const parenNest = (n: number) => `SELECT ${"(".repeat(n)}1${")".repeat(n)} FROM t;`;

function tooDeep(sql: string) {
  for (const target of supportedDialects()) {
    try {
      translate(sql, target);
    } catch (e) {
      assert(e instanceof SqlRenderError && e.kind === "TooDeep", `${target}: ${e}`);
      continue;
    }
    throw new Error(`${target}: expected TooDeep`);
  }
}

Deno.test("deep nesting returns TooDeep instead of trapping", () => {
  tooDeep(parenNest(257));
  tooDeep(parenNest(5000));
  tooDeep(caseNest(257));
  tooDeep(caseNest(5000));
});

Deno.test("the deepest accepted nesting translates on every target", () => {
  for (const target of supportedDialects()) {
    for (const sql of [parenNest(255), caseNest(255)]) {
      const out = translate(sql, target);
      assert(out.length > 0, `${target}: empty`);
    }
  }
});

Deno.test("the module is still usable after the errors", () => {
  assert(translate(SQL, "postgresql").endsWith("LIMIT 10;"), "usable");
});
