import {
  isPoisonedForTests,
  panicForTests,
  reinitialize,
  SqlRenderError,
  supportedDialects,
  translate,
  translateBetween,
  translateFrom,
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

Deno.test("a trap is reported as Engine and the instance is replaced", async () => {
  try {
    panicForTests();
    throw new Error("expected a trap");
  } catch (e) {
    assert(e instanceof SqlRenderError && e.kind === "Engine", `${e}`);
    assert(isPoisonedForTests(), "the instance should be marked unusable");
  }
  await reinitialize();
  assert(!isPoisonedForTests(), "replaced");
  assert(translate(SQL, "postgresql") === LIMIT_10, "after reinitialize()");
});

Deno.test("concurrent reinitialize() calls install one replacement", async () => {
  try {
    panicForTests();
    throw new Error("expected a trap");
  } catch (e) {
    assert(e instanceof SqlRenderError && e.kind === "Engine", `${e}`);
  }
  await Promise.all([reinitialize(), reinitialize(), reinitialize()]);
  assert(!isPoisonedForTests(), "replaced");
  assert(translate(SQL, "postgresql") === LIMIT_10, "after concurrent reinitialize()");
});

Deno.test("the module is still usable after the errors", () => {
  assert(translate(SQL, "postgresql") === LIMIT_10, "usable");
});

// HANA input. The expected outputs are the ones sqlrender-core's tests/hana_read.rs pins.
function expectError(fn: () => unknown, kind: string): SqlRenderError {
  try {
    fn();
  } catch (e) {
    assert(e instanceof SqlRenderError, `not a SqlRenderError: ${e}`);
    assert(e.kind === kind, `kind ${e.kind}, wanted ${kind}: ${e.message}`);
    return e;
  }
  throw new Error(`expected ${kind}`);
}

Deno.test("translateFrom reads HANA with schema placeholders", () => {
  for (const target of ["postgresql", "duckdb"]) {
    const out = translateFrom("SELECT * FROM $$SCHEMA$$.person", "hana", target, {
      schemaPlaceholders: { SCHEMA: "cdm" },
    });
    assert(out === 'SELECT * FROM "cdm".person', `${target}: ${out}`);
  }
});

Deno.test("translateFrom writes ? parameters in the requested style", () => {
  const sql = "SELECT a FROM t WHERE a = ? AND b LIKE '%?%'";
  const dollar = translateFrom(sql, "hana", "postgresql", { paramStyle: "dollar" });
  assert(dollar === "SELECT a FROM t WHERE a = $1 AND b LIKE '%?%'", dollar);
  const question = translateFrom(sql, "hana", "postgresql");
  assert(question === sql, question);
  const typed = translateFrom(
    "SELECT a FROM t WHERE d >= ? AND e < ? AND f = ? AND g = ?",
    "hana",
    "duckdb",
    { paramStyle: "dollar", paramTypes: ["date", "timestamp", "text", "number"] },
  );
  assert(
    typed ===
      "SELECT a FROM t WHERE d >= CAST($1 AS DATE) AND e < CAST($2 AS TIMESTAMP) AND f = $3 AND g = $4",
    typed,
  );
});

Deno.test("translateFrom passes a binary parameter through uncast", () => {
  const sql = 'INSERT INTO "Config" ("Id", "Data", "Changed") VALUES (?, ?, ?)';
  const paramTypes: Array<"text" | "binary" | "date"> = ["text", "binary", "date"];
  const dollar = translateFrom(sql, "hana", "postgresql", { paramStyle: "dollar", paramTypes });
  assert(
    dollar === 'INSERT INTO "Config" ("Id", "Data", "Changed") VALUES ($1, $2, CAST($3 AS DATE))',
    dollar,
  );
  for (const target of ["duckdb", "trexdb"] as const) {
    const question = translateFrom(sql, "hana", target, { paramTypes });
    assert(
      question === 'INSERT INTO "Config" ("Id", "Data", "Changed") VALUES (?, ?, CAST(? AS DATE))',
      `${target}: ${question}`,
    );
  }
});

Deno.test("translateFrom with sql server is translate", () => {
  for (const target of supportedDialects()) {
    assert(
      translateFrom(SQL, "sql server", target) === translate(SQL, target),
      target,
    );
  }
});

Deno.test("an unsupported HANA construct names itself", () => {
  const e = expectError(() => translateFrom("SET SCHEMA s", "hana", "postgresql"), "Unsupported");
  assert(typeof e.construct === "string" && e.construct.includes("statement"), `${e.construct}`);
});

Deno.test("invalid options and sources are rejected", () => {
  const bad: Array<Record<string, unknown>> = [
    { paramStyle: "named" },
    { paramStyle: 1 },
    { paramTypes: ["bool"] },
    { paramTypes: "text" },
    { schemaPlaceholders: { SCHEMA: 1 } },
    { schemaPlaceholders: ["cdm"] },
    { schemaPlaceholders: "cdm" },
    { schemaPlaceholders: new Map([["SCHEMA", "cdm"]]) },
    { upsertKeys: { T: ["K"] } },
    { paramstyle: "dollar" },
  ];
  for (const options of bad) {
    // deno-lint-ignore no-explicit-any
    expectError(() => translateFrom("SELECT 1", "hana", "postgresql", options as any), "InvalidOption");
  }
  const e = expectError(() => translateFrom("SELECT 1", "mysql" as never, "postgresql"), "UnknownDialect");
  assert(e.message.length > 0, "message");
});

Deno.test("the nesting limits apply to translateFrom", () => {
  expectError(() => translateFrom(parenNest(201), "hana", "postgresql"), "TooDeep");
  expectError(() => translateFrom(unionChain(150), "hana", "duckdb"), "TooDeep");
  assert(!isPoisonedForTests(), "no host overflow");
});

Deno.test("translateBetween compatible equals translate", () => {
  for (const target of supportedDialects()) {
    const r = translateBetween(SQL, "sql server", target);
    assert(r.mode === "compatible", `${target}: mode ${r.mode}`);
    const joined = r.statements.join(";\n") + (r.terminated ? ";" : "");
    assert(joined === translate(SQL, target), `${target}: ${joined}`);
    assert(r.binds.length === 0 && r.admits.length === 0, `${target}: binds or admits`);
  }
});

Deno.test("translateBetween exact postgresql to hana with a catalog", () => {
  const r = translateBetween("select person_id from person", "postgresql", "hana", {
    mode: "exact",
    defaultSchema: "CDM",
    catalog: [{ schema: "CDM", table: "PERSON", column: "PERSON_ID", type: "INTEGER" }],
  });
  assert(r.mode === "exact", `mode ${r.mode}`);
  const sql = r.statements.join(";");
  assert(sql.includes('"CDM"."PERSON"') && !sql.includes('"c1"'), sql);
  assert(r.columns === 1, `columns ${r.columns}`);
  assert(r.binds.length === 0 && r.admits.length === 0, "binds or admits");
});

Deno.test("translateBetween exact duckdb to hana declines (proven through trex's scan only)", () => {
  const e = expectError(
    () =>
      translateBetween("select person_id from person", "duckdb", "hana", {
        mode: "exact",
        defaultSchema: "cdm",
        catalog: [{ schema: "CDM", table: "PERSON", column: "PERSON_ID", type: "BIGINT" }],
      }),
    "Unsupported",
  );
  assert(e.message.includes("through the native view"), e.message);
});

Deno.test("translateBetween exact hana to duckdb with a catalog", () => {
  const sql = 'SELECT "PERSON_ID" FROM "CDM"."PERSON" ORDER BY "PERSON_ID"';
  const r = translateBetween(sql, "hana", "duckdb", {
    mode: "exact",
    defaultSchema: "CDM",
    catalog: [
      { schema: "CDM", table: "PERSON", column: "PERSON_ID", type: "INTEGER", sourceType: "int32" },
    ],
  });
  assert(r.mode === "exact", `mode ${r.mode}`);
  assert(r.statements.length === 1 && r.statements[0].includes("NULLS FIRST"), r.statements.join(";"));
  assert(r.columns === 1, `columns ${r.columns}`);
  assert(r.binds.length === 0 && r.admits.length === 0, "binds or admits");
});

Deno.test("errors never show parameter values", () => {
  let error: SqlRenderError | undefined;
  try {
    // A statement with a parameter and no way to translate it in compatible mode from HANA.
    translateBetween("SELECT a FROM t WHERE a = ?", "hana", "duckdb", { params: ["int32"] });
  } catch (e) {
    error = e as SqlRenderError;
  }
  assert(error instanceof SqlRenderError, "expected a SqlRenderError");
  assert(!("value" in error), "the error has a value field");
  assert(!JSON.stringify(error).includes('"value"'), "the error JSON has a value");
  for (const [options, kind] of [
    [{ mode: "fast" }, "InvalidOption"],
    [{ catalog: [{ schema: "S" }] }, "InvalidOption"],
    [{ params: ["int7"] }, "InvalidOption"],
    [{ unknown: 1 }, "InvalidOption"],
  ] as const) {
    try {
      translateBetween("SELECT 1", "sql server", "duckdb", options as never);
      throw new Error(`expected ${kind}`);
    } catch (e) {
      assert(e instanceof SqlRenderError && e.kind === kind, `${JSON.stringify(options)}: ${e}`);
      assert(!("value" in (e as object)), "the error has a value field");
    }
  }
});
