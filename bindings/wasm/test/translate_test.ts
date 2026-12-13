import {
  isPoisonedForTests,
  reinitialize,
  SqlRenderError,
  supportedDialects,
  translate,
  translateUncheckedForTests,
} from "../pkg/index.js";

function assert(cond: unknown, msg: string): asserts cond {
  if (!cond) throw new Error(msg);
}

const SQL = "SELECT TOP 10 * FROM my_table WHERE a = b;";

// What SqlRender's own snapshots (fixtures/snapshots) give for SQL; the targets without a
// snapshot entry for this statement keep T-SQL's TOP or use another row limit.
const LIMIT_10 = "SELECT * FROM my_table WHERE a = b LIMIT 10;";
const EXPECTED: Record<string, string | RegExp> = {
  duckdb: LIMIT_10,
  trexdb: LIMIT_10,
  postgresql: LIMIT_10,
  hive: LIMIT_10,
  impala: LIMIT_10,
  netezza: LIMIT_10,
  snowflake: LIMIT_10,
  spark: LIMIT_10,
  sqlite: LIMIT_10,
  "sqlite extended": LIMIT_10,
  bigquery: "select * from my_table where a = b limit 10;",
  oracle: "SELECT * FROM my_table WHERE a = b FETCH FIRST 10 ROWS ONLY;",
  "sql server": /TOP 10|FETCH|LIMIT 10/i,
  pdw: /TOP 10|FETCH|LIMIT 10/i,
  synapse: /TOP 10|FETCH|LIMIT 10/i,
  redshift: /TOP 10|FETCH|LIMIT 10/i,
  iris: /TOP 10|FETCH|LIMIT 10/i,
};

Deno.test("every supported target translates an OHDSI statement", () => {
  const targets = supportedDialects();
  assert(targets.length === 17, `expected 17 targets, got ${targets.length}`);
  for (const target of targets) {
    const want = EXPECTED[target];
    assert(want !== undefined, `no expectation for ${target}`);
    const out = translate(SQL, target);
    if (typeof want === "string") {
      assert(out === want, `${target}: ${out}`);
    } else {
      assert(want.test(out) && out.includes("my_table"), `${target}: ${out}`);
    }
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
const subqueryNest = (n: number) => {
  let s = "SELECT 1 AS a";
  for (let i = 0; i < n; i++) s = `SELECT a FROM (${s}) t${i}`;
  return `${s};`;
};
const unionChain = (terms: number) => `${Array(terms).fill("SELECT 1 AS a").join(" UNION ALL ")};`;

function assertTooDeep(sql: string) {
  for (const target of supportedDialects()) {
    try {
      translate(sql, target);
    } catch (e) {
      assert(e instanceof SqlRenderError && e.kind === "TooDeep", `${target}: ${e}`);
      // The nesting limit refused it; the module itself never overflowed.
      assert(!isPoisonedForTests(), `${target}: the host call stack overflowed`);
      continue;
    }
    throw new Error(`${target}: expected TooDeep`);
  }
}

function assertTranslates(sql: string) {
  for (const target of supportedDialects()) {
    const out = translate(sql, target);
    assert(out.length > 0, `${target}: empty`);
    assert(!isPoisonedForTests(), `${target}: the host call stack overflowed`);
  }
}

Deno.test("deep nesting returns TooDeep instead of trapping", () => {
  assertTooDeep(parenNest(201));
  assertTooDeep(parenNest(5000));
  assertTooDeep(caseNest(201));
  assertTooDeep(caseNest(5000));
});

Deno.test("the deepest accepted nesting translates on every target", () => {
  assertTranslates(parenNest(200));
  assertTranslates(caseNest(200));
});

Deno.test("nested sub-queries: the accepted depth translates, deeper is TooDeep", () => {
  assertTranslates(subqueryNest(8));
  assertTooDeep(subqueryNest(9));
  assertTooDeep(subqueryNest(200));
});

Deno.test("UNION chains: the accepted length translates, longer is TooDeep", () => {
  assertTranslates(unionChain(101));
  assertTooDeep(unionChain(102));
  assertTooDeep(unionChain(514));
});

Deno.test("a real call stack overflow is reported and the instance is replaced", async () => {
  // Bypasses the nesting check, so the module recurses until the host's call stack is gone (505
  // parentheses stay under the engine's own nesting guard of 512).
  const overflow = () => {
    try {
      translateUncheckedForTests(parenNest(505), "postgresql");
    } catch (e) {
      assert(e instanceof SqlRenderError && e.kind === "TooDeep", `${e}`);
      assert(isPoisonedForTests(), "the instance should be marked unusable");
      return;
    }
    throw new Error("expected an overflow");
  };

  // The replacement is prepared at once; once it is ready the next call just works.
  overflow();
  await new Promise((resolve) => setTimeout(resolve, 500));
  assert(translate(SQL, "postgresql") === LIMIT_10, "after the transparent replacement");
  assert(!isPoisonedForTests(), "replaced");

  // Or wait for it explicitly.
  overflow();
  await reinitialize();
  assert(translate(SQL, "oracle") === EXPECTED.oracle, "after reinitialize()");
  assert(translate(subqueryNest(3), "duckdb").length > 0, "still translates real statements");
});

Deno.test("the module is still usable after the errors", () => {
  assert(translate(SQL, "postgresql") === LIMIT_10, "usable");
});
