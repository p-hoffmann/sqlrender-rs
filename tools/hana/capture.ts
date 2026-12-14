// Captures the HANA SQL that D2E's query-gen-svc produces, together with the output of D2E's
// current regex translators, into fixtures/hana/corpus.jsonl.
//
// Run from a D2E checkout (corpus.meta.json records the commit used):
//
//   cd <d2e>/plugins/functions/query-gen-svc
//   deno run -A --no-lock --sloppy-imports --config deno.json <this-repo>/tools/hana/capture.ts \
//       --d2e <d2e> --out <this-repo>/fixtures/hana/corpus.jsonl
//
// Only SQL text and parameter TYPES are recorded; parameter values never reach the output.
// Generation is deterministic: Math.random and QueryObject.shortId are seeded per case.
// Ids are kept per source case: an existing corpus at --out (or --previous) supplies the ids of
// the cases it already holds (matched by source, ignoring D2E line numbers); new cases get ids
// after the highest one.

import { describe as _d } from "jsr:@std/testing@1/bdd";
import { expect } from "jsr:@std/expect@1";
import { parseArgs } from "jsr:@std/cli@1/parse-args";

void _d;

const args = parseArgs(Deno.args, { string: ["d2e", "out", "previous"] });
if (!args.d2e || !args.out) {
  console.error("usage: capture.ts --d2e <d2e checkout> --out <corpus.jsonl>");
  Deno.exit(2);
}
const D2E: string = args.d2e.replace(/\/$/, "");
const FN = `${D2E}/plugins/functions`;
const QG = `${FN}/query-gen-svc`;
const imp = (p: string) => import("file://" + p);

// query-gen-svc validates its environment at import time; these are the generator defaults.
for (const [k, v] of Object.entries({ SQL_RETURN_ON: "false", LOCAL_DEBUG: "false", USE_LIKE_SEARCH: "false", SERVICE_ROUTES: "{}" })) {
  if (Deno.env.get(k) === undefined) Deno.env.set(k, v);
}

// ---------------------------------------------------------------- determinism

function mulberry32(seed: number) {
  return () => {
    seed |= 0;
    seed = (seed + 0x6d2b79f5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}
function hashString(s: string): number {
  let h = 2166136261;
  for (let i = 0; i < s.length; i++) h = Math.imul(h ^ s.charCodeAt(i), 16777619);
  return h >>> 0;
}
let rnd = mulberry32(1);
Math.random = () => rnd();
function seedFor(name: string) {
  rnd = mulberry32(hashString(name));
}

// ---------------------------------------------------------------- D2E modules

const { QueryGenSvc } = await imp(`${QG}/src/svc/QueryGenSvc.ts`);
const { Settings } = await imp(`${QG}/src/qe/settings/Settings.ts`);
const { bookmarkToIFRBackend } = await imp(`${QG}/src/utils/formatter/BookmarkFormatter.ts`);
const { DomainValuesSvc } = await imp(`${QG}/src/svc/DomainValuesSvc.ts`);
const { QueryObject } = await imp(`${FN}/_shared/alp-base-utils/src/QueryObject.ts`);
const { translateHanaToPostgres, translateHanaToDuckdb } = await imp(
  `${FN}/_shared/alp-base-utils/src/helpers/hanaTranslation.ts`,
);
const { getCensoringThreshold } = await imp(`${QG}/src/utils/censoringThreshold.ts`);
const conceptSets = await imp(`${QG}/src/utils/formatter/ConceptSetToConceptConverter.ts`);
const { DisableLogger } = await imp(`${QG}/src/utils/Logger.ts`);
DisableLogger();
for (const m of ["log", "info", "warn", "debug", "error"] as const) console[m] = () => {};

QueryObject.prototype.shortId = function () {
  return Math.floor(rnd() * 0xffffffff).toString(16).padStart(8, "0");
};

// ---------------------------------------------------------------- corpus

interface Row {
  id: string;
  source: string;
  sql: string;
  params: string[];
  legacy_postgresql: string;
  legacy_duckdb: string;
}
const rows: Row[] = [];
const seen = new Set<string>();
const sources = new Set<string>();

const previousIds = new Map<string, string>();
{
  const prev = args.previous ?? args.out;
  let text = "";
  try {
    text = Deno.readTextFileSync(prev);
  } catch (e) {
    if (args.previous || !(e instanceof Deno.errors.NotFound)) throw e;
  }
  for (const line of text.split("\n")) {
    if (!line.trim()) continue;
    const r = JSON.parse(line);
    previousIds.set(caseKey(r.source), r.id);
  }
}

function caseKey(source: string): string {
  return source.replace(/\.ts:\d+/g, ".ts");
}

function pushRow(r: Omit<Row, "id">) {
  const key = caseKey(r.source);
  if (sources.has(key)) throw new Error(`duplicate source: ${r.source}`);
  sources.add(key);
  rows.push({ id: previousIds.get(key) ?? "", ...r });
}

const idNumber = (id: string) => Number(id.slice("hana-".length));

// Rows of cases already in the previous corpus keep their id; new cases are numbered after the
// highest previous id, in generation order.
function assignIds(): Row[] {
  let next = Math.max(0, ...[...previousIds.values()].map(idNumber));
  for (const r of rows) {
    if (!r.id) r.id = `hana-${String(++next).padStart(4, "0")}`;
  }
  return [...rows].sort((a, b) => idNumber(a.id) - idNumber(b.id));
}
const failures: string[] = [];
let duplicates = 0;

function translations(sql: string, placeholders: any[]) {
  let pg: string, duck: string;
  try {
    pg = translateHanaToPostgres(sql, "cdm_schema", "vocab_schema", "results_schema");
  } catch (e) {
    pg = "ERROR " + e;
  }
  try {
    duck = translateHanaToDuckdb(sql, "cdm_schema", "vocab_schema", "results_schema", placeholders);
  } catch (e) {
    duck = "ERROR " + e;
  }
  return { pg, duck };
}

// Mirrors analytics-svc execution: numeric params are inlined, the rest become `?`, and
// "patient.*" aliases are shortened, then today's regex translators run.
function record(source: string, queryString: string, parameterPlaceholders: any[]) {
  if (!queryString || !queryString.trim()) return;
  const q = new QueryObject(queryString, parameterPlaceholders || [], true);
  const prep = q._prepareQuery();
  const sql: string = q.shortenIdentifier(prep.sql);
  if (/\bFROM\s+WHERE\b/i.test(sql)) {
    // query-gen renders an empty FROM for a self-referential reference join in some configs.
    failures.push(`${source}: query-gen emitted an empty FROM clause`);
    return;
  }
  if (seen.has(sql)) {
    duplicates++;
    return;
  }
  seen.add(sql);
  const t = translations(sql, prep.placeholders);
  pushRow({
    source,
    sql,
    params: prep.placeholders.map((p: any) => p.type),
    legacy_postgresql: t.pg,
    legacy_duckdb: t.duck,
  });
}

// A statement that is not produced by running query-gen (templates quoted from D2E code).
function recordLiteral(source: string, sql: string, paramTypes: string[] = []) {
  if (seen.has(sql)) {
    duplicates++;
    return;
  }
  seen.add(sql);
  const t = translations(sql, paramTypes.map((type) => ({ type })));
  pushRow({
    source,
    sql,
    params: paramTypes,
    legacy_postgresql: t.pg,
    legacy_duckdb: t.duck,
  });
}

function recordResult(source: string, r: any) {
  if (r?.queryObject?.queryString) record(source, r.queryObject.queryString, r.queryObject.parameterPlaceholders);
  if (r?.pCountQueryObject?.queryString) {
    record(source + " (pcount)", r.pCountQueryObject.queryString, r.pCountQueryObject.parameterPlaceholders);
  }
  const em = r?.entityQueryMap;
  if (Array.isArray(em)) {
    for (const e of em) record(`${source} (entity ${e.entity})`, e.query.queryString, e.query.parameterPlaceholders);
  }
}

async function guarded(name: string, fn: () => Promise<void> | void) {
  seedFor(name);
  try {
    await fn();
  } catch (e) {
    failures.push(`${name}: ${String((e as any)?.message ?? e).split("\n")[0].slice(0, 160)}`);
  }
}

// ---------------------------------------------------------------- 1. D2E spec files

const DAYS_FILES = [
  "spec/svc/DomainValuesSvc_test.ts",
  "spec/qe/query_gen_svc_hana_edge_cases_test.ts",
];

let currentTest = "";
const hooks: Array<() => void> = [];
function hook(proto: any, method: string, handler: (out: any, self: any) => void) {
  const orig = proto[method];
  proto[method] = function (...a: any[]) {
    const out = orig.apply(this, a);
    if (out && typeof out.then === "function") return out.then((v: any) => (handler(v, this), v));
    handler(out, this);
    return out;
  };
  hooks.push(() => (proto[method] = orig));
}

function recordQO(source: string, qo: any) {
  if (qo && typeof qo.queryString === "string") record(source, qo.queryString, qo.parameterPlaceholders);
}

// Minimal jest/jasmine-style runner so D2E's own spec files can run outside `deno test`.
type Test = { name: string; fn: () => any; before: Array<() => any>; after: Array<() => any> };
const tests: Test[] = [];
const nameStack: string[] = [];
const beforeStack: Array<Array<() => any>> = [];
const afterStack: Array<Array<() => any>> = [];
const spies: Array<() => void> = [];

function installGlobals() {
  const g: any = globalThis;
  g.describe = (name: string, fn: () => void) => {
    nameStack.push(name);
    beforeStack.push([]);
    afterStack.push([]);
    fn();
    nameStack.pop();
    beforeStack.pop();
    afterStack.pop();
  };
  g.it = (name: string, fn: () => any) => {
    tests.push({
      name: [...nameStack, name].join(" > "),
      fn,
      before: beforeStack.flat(),
      after: afterStack.flat().reverse(),
    });
  };
  g.beforeEach = (fn: () => any) => beforeStack[beforeStack.length - 1]?.push(fn);
  g.afterEach = (fn: () => any) => afterStack[afterStack.length - 1]?.push(fn);
  g.expect = expect;
  g.spyOn = (obj: any, m: string) => {
    const orig = obj[m];
    let impl: any = orig;
    const spy: any = function (...a: any[]) {
      return impl.apply(this, a);
    };
    spy.and = {
      returnValue(v: any) {
        impl = () => v;
        return spy;
      },
      callFake(f: any) {
        impl = f;
        return spy;
      },
    };
    obj[m] = spy;
    spies.push(() => (obj[m] = orig));
    return spy;
  };
}

async function runSpecFiles() {
  installGlobals();
  hook(DomainValuesSvc.prototype, "generateQuery", (qo) => recordQO(`spec :: ${currentTest}`, qo));
  hook(QueryGenSvc.prototype, "generateQuery", (r) => recordResult(`spec :: ${currentTest}`, r));
  hook(QueryGenSvc.prototype, "appendPluginSpecificQueries", (qo) => recordQO(`spec :: ${currentTest}`, qo));
  hook(QueryGenSvc.prototype, "getPCountQueryObject", (qo) => recordQO(`spec :: ${currentTest} (pcount)`, qo));

  for (const rel of DAYS_FILES) {
    tests.length = 0;
    await imp(`${QG}/${rel}`);
    for (const t of tests) {
      currentTest = `${rel} :: ${t.name}`;
      seedFor(currentTest);
      try {
        for (const b of t.before) await b();
        await t.fn();
        for (const a of t.after) await a();
      } catch (e) {
        failures.push(`spec ${currentTest}: ${String((e as any)?.message ?? e).split("\n")[0].slice(0, 160)}`);
      } finally {
        spies.splice(0).reverse().forEach((r) => r());
      }
    }
  }
  hooks.splice(0).reverse().forEach((r) => r());
}

// ---------------------------------------------------------------- 2. MRI request fixtures

async function runMriRequests() {
  const { mock_config } = await imp(`${QG}/spec/data/pa/mock_config.ts`);
  const { dw_views_config } = await imp(`${QG}/spec/data/pa/dw_views_config.ts`);
  const { pholderTableMap } = await imp(`${QG}/spec/data/global/pholdertablemap.ts`);
  const { dw_views_pholderTableMap } = await imp(`${QG}/spec/data/global/dw_views_pholdertablemap.ts`);
  const dir = `${QG}/spec/mri/req_transformation/requests`;
  const files = [...Deno.readDirSync(dir)].map((e) => e.name).filter((n) => n.endsWith(".in.ts")).sort();
  const variants: Array<[string, any, any]> = [
    ["mock_config", mock_config, pholderTableMap],
    ["dw_views_config", dw_views_config, dw_views_pholderTableMap],
  ];
  for (const f of files) {
    const mod = await imp(`${dir}/${f}`);
    const type = f.split("_")[1];
    for (const [label, cfg, map] of variants) {
      for (const dialect of ["hana"]) {
        const name = `spec/mri/req_transformation/requests/${f} [${label}]`;
        await guarded(name, async () => {
          const config = JSON.parse(JSON.stringify(cfg));
          const settings = new Settings();
          const svc = new QueryGenSvc(
            type,
            JSON.parse(JSON.stringify(mod.input)),
            config,
            settings,
            map,
            { insert: false },
            getCensoringThreshold(config),
            dialect,
          );
          recordResult(name, await svc.generateQuery());
        });
      }
    }
  }
}

// ---------------------------------------------------------------- 3. seeded CDM configs

function extractConst(text: string, name: string): any {
  const start = text.search(new RegExp(`^(export )?const ${name} = \\{`, "m"));
  if (start < 0) throw new Error(`const ${name} not found`);
  const open = text.indexOf("{", start);
  const end = open + text.slice(open).search(/\n\};?\n/);
  return (0, eval)("(" + text.slice(open, end + 2) + ")");
}

const seedText = Deno.readTextFileSync(`${FN}/mri-pg-config/src/db/seeds/03_Config.ts`);
const seedFile = "plugins/functions/mri-pg-config/src/db/seeds/03_Config.ts";
const CONFIGS: Record<string, { cdw: any; pa: any }> = {
  "omop-default": {
    cdw: extractConst(seedText, "cdwConfigDuckdb"),
    pa: extractConst(seedText, "paConfigDuckdb"),
  },
  "omop-hana-lean": {
    cdw: extractConst(seedText, "omopHanaLeanCdwConfig"),
    pa: extractConst(seedText, "omopHanaLeanPAConfig"),
  },
};

function backendConfig(cfg: { cdw: any; pa: any }, entryExit = false) {
  const c = JSON.parse(JSON.stringify(cfg.cdw));
  c.chartOptions = JSON.parse(JSON.stringify(cfg.pa.chartOptions));
  c.panelOptions = JSON.parse(JSON.stringify(cfg.pa.panelOptions || {}));
  c.panelOptions.cohortEntryExit = entryExit;
  return c;
}

const fc = (configPath: string, n: number, attrs: any[] = [], name = "X", extra: any = {}) => ({
  content: [{
    configPath,
    instanceNumber: n,
    instanceID: n ? `${configPath}.${n}` : configPath,
    name,
    inactive: false,
    type: "FilterCard",
    attributes: { content: attrs, type: "BooleanContainer", op: "AND" },
    advanceTimeFilter: null,
    ...extra,
  }],
  type: "BooleanContainer",
  op: "OR",
});
const attr = (inst: string, configAttr: string, constraints: any[] = []) => ({
  configPath: configAttr,
  instanceID: inst,
  type: "Attribute",
  constraints: {
    content: constraints.length ? [{ content: constraints, type: "BooleanContainer", op: "AND" }] : [],
    type: "BooleanContainer",
    op: "OR",
  },
});
const expr = (operator: string, value: any) => ({ type: "Expression", operator, value });
function bookmark(cards: any[], axisSelection: any[], extra: any = {}) {
  return {
    filter: { configMetadata: { id: "cfg", version: "A" }, cards: { content: cards, type: "BooleanContainer", op: "AND" }, ...(extra.filter || {}) },
    chartType: extra.chartType || "stacked",
    axisSelection,
    metadata: { version: 3 },
  };
}
const yAxis = { attributeId: "patient.attributes.pcount", categoryId: "y1" };
const xAxis = (id: string, c = "x1", binsize?: any) => ({ attributeId: id, categoryId: c, ...(binsize !== undefined ? { binsize } : {}) });

interface Case {
  type: string;
  bm: any;
  opt?: any;
  ifrExtra?: any;
  entryExit?: boolean;
}

async function runCase(set: string, name: string, c: Case) {
  const cfg = CONFIGS[set];
  const source = `${seedFile} (${set}) :: ${name}`;
  await guarded(source, async () => {
    const config = backendConfig(cfg, !!c.entryExit);
    // As api/controllers/query.ts: concept sets become concept ids before query generation.
    const ifr: any = await conceptSets.updateIfrWithConcepts(
      config,
      await bookmarkToIFRBackend(JSON.parse(JSON.stringify(c.bm))),
      "dataset",
      "token",
    );
    Object.assign(ifr, c.ifrExtra || {});
    if (c.type === "plugin") ifr.uniquePatientTempTableName = '"#MRI_PLUGIN_abc123"';
    const settings = new Settings().initAdvancedSettings(config.advancedSettings);
    const pmap = settings.getPlaceholderMap();
    const svc: any = new QueryGenSvc(
      c.type,
      ifr,
      config,
      settings,
      pmap,
      { insert: false, ...(c.opt || {}) },
      getCensoringThreshold(config),
      "hana",
    );
    svc.uniquePatientTempTableName = "#TMP_PATIENTS_abc123";
    const r = await svc.generateQuery();
    recordResult(source, r);
    if ((c.opt || {}).createCohort) {
      // Mirrors query-gen-svc api/controllers/cohort.ts and analytics-svc CohortEndpoint.
      const stream = `
                WITH cohortdata AS (
                    SELECT
                    "pTable".${pmap["@PATIENT.PATIENT_ID"]} AS SUBJECT_ID,
                    %(cohortDefinitionId)f AS COHORT_DEFINITION_ID
                ${r.queryObject.queryString}
                ), obsdata AS (
                    SELECT
                        COALESCE(op.${pmap["@OBSPER.START"]}, '1900-01-01') AS COHORT_START_DATE,
                        COALESCE(op.${pmap["@OBSPER.END"]}, '2099-12-31') AS COHORT_END_DATE,
                        op.${pmap["@OBSPER.PATIENT_ID"]} AS PATIENT_ID
                    FROM
                        ${pmap["@OBSPER"]} op
                )
                SELECT
                    cohortdata.COHORT_DEFINITION_ID,
                    cohortdata.SUBJECT_ID,
                    COALESCE(obsdata.COHORT_START_DATE, '1900-01-01') AS COHORT_START_DATE,
                    COALESCE(obsdata.COHORT_END_DATE, '2099-12-31') AS COHORT_END_DATE
                FROM
                    cohortdata
                LEFT JOIN
                    obsdata ON cohortdata.SUBJECT_ID = obsdata.PATIENT_ID
                `;
      const ins = `INSERT INTO ${pmap["@COHORT"]} (COHORT_DEFINITION_ID, SUBJECT_ID, COHORT_START_DATE, COHORT_END_DATE) ${stream}`;
      const q1 = QueryObject.formatDict(ins, { cohortDefinitionId: 7 });
      record(source + " (cohort insert)", q1.queryString, [...r.queryObject.parameterPlaceholders, ...q1.parameterPlaceholders]);
    }
  });
}

async function runDomainValues(set: string, name: string, path: string, search = "diab") {
  const source = `${seedFile} (${set}) :: domain values ${name}`;
  await guarded(source, async () => {
    const q = await new DomainValuesSvc(backendConfig(CONFIGS[set]), path, 100, search).generateQuery();
    record(source, q.queryString, q.parameterPlaceholders);
  });
}

// The most frequent non-zero concept id of each Eunomia GiBleed 5.3 column, so concept-set filters
// select rows; 0 rows exist for the remaining columns, which get FALLBACK_CONCEPT_ID.
const EUNOMIA_CONCEPT_IDS: Record<string, number> = {
  'CONDERA."CONDITION_CONCEPT_ID"': 40481087,
  'COND."CONDITION_CONCEPT_ID"': 40481087,
  'COND."CONDITION_TYPE_CONCEPT_ID"': 32020,
  'COND."CONDITION_SOURCE_CONCEPT_ID"': 40481087,
  'DRUGERA."DRUG_CONCEPT_ID"': 1125315,
  'DRUGEXP."DRUG_CONCEPT_ID"': 1127433,
  'DRUGEXP."DRUG_TYPE_CONCEPT_ID"': 38000177,
  'DRUGEXP."DRUG_SOURCE_CONCEPT_ID"': 1127433,
  'MEAS."MEASUREMENT_CONCEPT_ID"': 3006322,
  'MEAS."MEASUREMENT_TYPE_CONCEPT_ID"': 5001,
  'OBS."OBSERVATION_CONCEPT_ID"': 4323208,
  'OBS."OBSERVATION_TYPE_CONCEPT_ID"': 38000280,
  'OBSPER."PERIOD_TYPE_CONCEPT_ID"': 44814724,
  'PROC."PROCEDURE_CONCEPT_ID"': 4107731,
  'PROC."PROCEDURE_TYPE_CONCEPT_ID"': 38000275,
  'PROC."PROCEDURE_SOURCE_CONCEPT_ID"': 4107731,
  'VISIT."VISIT_CONCEPT_ID"': 9201,
  'VISIT."VISIT_TYPE_CONCEPT_ID"': 44818517,
  'PATIENT."GENDER_CONCEPT_ID"': 8532,
  'PATIENT."RACE_CONCEPT_ID"': 8527,
  'PATIENT."ETHNICITY_CONCEPT_ID"': 38003563,
};
const FALLBACK_CONCEPT_ID = 4000000;

// Concept-set id (as the UI sends it) -> concept ids, answered in place of terminology-svc.
const conceptSetConcepts = new Map<string, number[]>();
conceptSets.mockables.getConceptIdsFromTerminologySvc = (ids: string[]) =>
  Promise.resolve(ids.flatMap((id) => conceptSetConcepts.get(id) ?? []));

function conceptSetValue(label: string, expression: string): string {
  const m = /@(\w+)\."(\w+)"/.exec(expression ?? "");
  const id = (m && EUNOMIA_CONCEPT_IDS[`${m[1]}."${m[2]}"`]) ?? FALLBACK_CONCEPT_ID;
  const setId = `conceptset:${label}`;
  conceptSetConcepts.set(setId, [id]);
  return setId;
}

function sampleConstraint(type: string, label = "", expression = ""): any[] {
  switch (String(type).toLowerCase()) {
    case "conceptset":
      return [expr("=", conceptSetValue(label, expression))];
    case "num":
    case "number":
    case "integer":
      return [expr(">=", 1)];
    case "time":
    case "date":
    case "datetime":
      return [expr(">=", "2015-01-01T00:00:00.000Z")];
    default:
      return [expr("=", "A")];
  }
}

interface AttrRef {
  entity: string | null; // null = patient
  id: string;
  type: string;
  expression: string;
}
function listAttributes(cdw: any): AttrRef[] {
  const out: AttrRef[] = [];
  for (const [id, a] of Object.entries<any>(cdw.patient?.attributes || {})) {
    out.push({ entity: null, id, type: a?.type, expression: a?.expression });
  }
  for (const [ent, e] of Object.entries<any>(cdw.patient?.interactions || {})) {
    for (const [id, a] of Object.entries<any>(e?.attributes || {})) {
      out.push({ entity: ent, id, type: a?.type, expression: a?.expression });
    }
  }
  return out;
}

async function runSeededConfigs() {
  for (const [set, cfg] of Object.entries(CONFIGS)) {
    const attrs = listAttributes(cfg.cdw);
    const entities = Object.keys(cfg.cdw.patient?.interactions || {});

    const basicAttrs = attrs.filter((a) => a.entity === null);
    const lean = set === "omop-hana-lean";
    const ageId = lean ? "Age" : "Age";
    const genderId = lean ? "Gender" : "Gender_concept_name";

    const basic = fc("patient", 0, [
      attr(`patient.attributes.${ageId}`, `patient.attributes.${ageId}`, [expr(">=", 18), expr("<=", 65)]),
      attr(`patient.attributes.${genderId}`, `patient.attributes.${genderId}`, [expr("=", "FEMALE")]),
    ], "Basic Data");

    // Fixed scenarios (patient count, chart types, plugin/patient list, cohort creation, entry/exit).
    await runCase(set, "patient_count_basic", { type: "totalpcount", bm: bookmark([basic], [yAxis]) });
    await runCase(set, "barchart_gender", {
      type: "aggquery",
      bm: bookmark([basic], [xAxis(`patient.attributes.${genderId}`), yAxis]),
    });
    await runCase(set, "barchart_binned_age", {
      type: "aggquery",
      bm: bookmark([basic], [xAxis(`patient.attributes.${ageId}`, "x1", "10"), yAxis]),
    });
    await runCase(set, "patient_list_plugin_paged", { type: "plugin", bm: bookmark([basic], [yAxis]), opt: { insert: true }, ifrExtra: { limit: 20, offset: 40 } });
    await runCase(set, "patient_list_plugin_cohort", { type: "plugin", bm: bookmark([basic], [yAxis]), opt: { insert: false, createCohort: true } });
    await runCase(set, "patient_list_plugin_entryexit", { type: "plugin", entryExit: true, bm: bookmark([basic], [yAxis]), opt: { insert: true }, ifrExtra: { limit: 20, offset: 0 } });
    await runCase(set, "pcount_entryexit", { type: "totalpcount", entryExit: true, bm: bookmark([basic], [yAxis]) });
    await runCase(set, "plugin_from_cohort_id", { type: "plugin", bm: bookmark([basic], [yAxis]), opt: { insert: true }, ifrExtra: { cohortId: 42, limit: 10, offset: 0 } });
    await runCase(set, "patient_list_patientdetail", {
      type: "patientdetail",
      bm: bookmark([basic], [yAxis, { attributeId: `patient.attributes.${genderId}`, categoryId: "y2", aggregation: "string_agg" }]),
      ifrExtra: { limit: 20, offset: 40 },
    });

    // Per attribute: filter on it (patient count), group by it (bar chart), suggest its domain values.
    for (const a of attrs) {
      const base = a.entity ? `patient.interactions.${a.entity}` : "patient";
      const cfgAttr = `${base}.attributes.${a.id}`;
      const inst = a.entity ? `${base}.1.attributes.${a.id}` : cfgAttr;
      const label = `${a.entity ?? "patient"}.${a.id}`;
      const card = a.entity
        ? fc(base, 1, [attr(inst, cfgAttr, sampleConstraint(a.type, `${set} ${label}`, a.expression))], "Entity A")
        : fc("patient", 0, [attr(inst, cfgAttr, sampleConstraint(a.type, `${set} ${label}`, a.expression))], "Basic Data");
      const cards = a.entity ? [card] : [card];
      await runCase(set, `filter ${label}`, { type: "totalpcount", bm: bookmark(cards, [yAxis]) });

      const axisCards = a.entity ? [fc(base, 1, [], "Entity A")] : [];
      await runCase(set, `group by ${label}`, { type: "aggquery", bm: bookmark(axisCards, [xAxis(inst), yAxis]) });
      await runDomainValues(set, label, cfgAttr);
    }

    // Two interactions combined, exclusion and event-sequence time filters.
    for (const ent of entities.slice(0, 6)) {
      const base = `patient.interactions.${ent}`;
      const c1 = fc(base, 1, [], "Entity A");
      const c2 = fc(base, 2, [], "Entity B");
      await runCase(set, `two ${ent} cards`, { type: "totalpcount", bm: bookmark([c1, c2], [yAxis]) });
      const ex = fc(base, 1, [], "Entity A", { excludeFilter: true });
      await runCase(set, `exclude ${ent}`, { type: "totalpcount", bm: bookmark([basic, ex], [yAxis]) });
    }
    void basicAttrs;
  }
}

// ---------------------------------------------------------------- 4. hand-picked statements

function lineOf(relFile: string, needle: string): string {
  const text = Deno.readTextFileSync(`${D2E}/${relFile}`).split("\n");
  const i = text.findIndex((l) => l.includes(needle));
  if (i < 0) throw new Error(`marker not found in ${relFile}: ${needle}`);
  return `${relFile}:${i + 1}`;
}

function runHandPicked() {
  const Q = "plugins/functions/query-gen-svc/src";
  const A = "plugins/functions/analytics-svc/src";
  const P = (s: string, needle: string) => lineOf(`${Q}/${s}`, needle);

  recordLiteral(
    P("qe/sql_generator2/Property.ts", `"IFNULL(" +`) + " (start/end default dates)",
    `SELECT IFNULL(P0."start", TO_DATE('0001-01-01')) AS s, IFNULL(P0."end", TO_DATE('9999-12-31')) AS e FROM $$SCHEMA$$."visit" P0`,
  );
  recordLiteral(
    P("qe/sql_generator2/Aggregation.ts", "DAYS_BETWEEN(\"KM_START\"") + " (KM survival days)",
    `SELECT DAYS_BETWEEN("KM_START", IFNULL("KM_END", "KM_MAX_DATE")) AS "SurvivalDays", CASE WHEN "KM_END" IS NULL THEN 1 ELSE 0 END AS "Censored" FROM KM_BASE WHERE "gr_cnt" >= 10 ORDER BY "SurvivalDays"`,
  );
  recordLiteral(
    P("qe/sql_generator2/Aggregation.ts", "ifnull(TO_NVARCHAR(%Q), 'NoValue')") + " (boxplot group id)",
    `SELECT ifnull(TO_NVARCHAR("g1"), 'NoValue') || ',' || COALESCE(TO_NVARCHAR("g2"), 'NoValue') AS GroupId, to_double("v") AS y FROM PatientRequest0`,
  );
  recordLiteral(
    P("qe/sql_generator2/Aggregation.ts", "COALESCE(TO_NVARCHAR(%Q), 'NoValue')") + " (cohort label)",
    `SELECT COALESCE(TO_NVARCHAR("g1"), 'NoValue') AS cohort FROM PatientRequest0`,
  );
  recordLiteral(
    P("qe/sql_generator2/Operator.ts", `"%UNSAFE(%Q, FUZZY(%UNSAFE))"`) + " (CONTAINS with FUZZY)",
    `SELECT 1 FROM $$VOCAB_SCHEMA$$."concept" R WHERE CONTAINS(R.concept_name, 'cat', FUZZY(0.8))`,
  );
  recordLiteral(
    P("qe/sql_generator2/Operator.ts", `this.op.trim() === "DAYS_BETWEEN"`) + " (DAYS_BETWEEN)",
    `SELECT 1 FROM $$SCHEMA$$."visit" V WHERE (DAYS_BETWEEN(V."start", V."end") > 30)`,
  );
  recordLiteral(
    P("svc/DomainValuesSvc.ts", "LIKE_REGEXPR '${escapeStringLiteral(searchQuery)}' FLAG 'i'") + " (search predicate)",
    `SELECT DISTINCT ( R.CONCEPT_NAME ) AS "value" FROM $$VOCAB_SCHEMA$$.CONCEPT R WHERE (R.CONCEPT_NAME) LIKE_REGEXPR 'diab' FLAG 'i' ORDER BY "value" ASC`,
  );
  recordLiteral(
    P("req_transformation/fast_util.ts", "toAggregateFunction") + " (aggregate templates)",
    `SELECT COUNT(DISTINCT(X."a")), COUNT(X."a"), AVG(X."a"), MAX(X."a"), MIN(X."a"), STRING_AGG(X."a",'|') FROM $$SCHEMA$$."measurement" X`,
  );
  recordLiteral(
    P("svc/QueryGenSvc.ts", "SELECT SUBJECT_ID AS") + " (plugin list from cohort id)",
    `INSERT INTO "#MRI_PLUGIN_abc123" SELECT "pTable".* FROM (SELECT SUBJECT_ID AS "patient.attributes.pcount.0" FROM $$SCHEMA$$.COHORT WHERE COHORT_DEFINITION_ID = ? ) "pTable" LIMIT 10 OFFSET 0`,
    ["text"],
  );
  recordLiteral(
    P("svc/QueryGenSvc.ts", "INSERT INTO ${this.uniquePatientTempTableName}") + " (INSERT INTO ... WITH ... SELECT)",
    `INSERT INTO "#MRI_PLUGIN_abc123" WITH PatientRequest0 AS (SELECT P0."person_id" AS "pid" FROM $$SCHEMA$$."person" P0) SELECT "pTable".* FROM (SELECT "pid" FROM PatientRequest0) "pTable" LIMIT 20 OFFSET 0`,
  );
  recordLiteral(
    lineOf(`${Q}/api/controllers/cohort.ts`, "WITH cohortdata AS (") + " (HANA streaming hint)",
    `SELECT "pid" FROM PatientRequest0 WITH HINT(NO_INLINE)`,
  );

  // kmquery and boxplot have no request processor in D2E, so query-gen cannot emit them today;
  // these are the shapes its Aggregation/QueryGenSvc templates build.
  recordLiteral(
    P("svc/QueryGenSvc.ts", "appendKMSpecificQueries") + " (kmquery template)",
    `WITH PatientRequest0 AS (SELECT P0."person_id" AS "patient.attributes.pcount.0", P0."person_id" AS "patient.attributes.pid", c1."CONDITION_START_DATE" AS "KM_START", d1."DEATH_DATE" AS "KM_END", km.km_max_date AS "KM_MAX_DATE" FROM $$SCHEMA$$."person" P0 INNER JOIN $$SCHEMA$$."condition_occurrence" c1 ON (P0."person_id" = c1."person_id") LEFT JOIN $$SCHEMA$$."death" d1 ON (P0."person_id" = d1."person_id") LEFT JOIN (SELECT "person_id" AS "pid", MAX("condition_end_date") km_max_date FROM $$SCHEMA$$."condition_occurrence" WHERE "condition_end_date" <= CURRENT_DATE GROUP BY "person_id") km ON km."pid" = P0."person_id" GROUP BY P0."person_id", c1."CONDITION_START_DATE", d1."DEATH_DATE", km.km_max_date), PatientCount AS (SELECT "patient.attributes.pcount.0", "patient.attributes.pid", "KM_START", "KM_END", "KM_MAX_DATE", "startEventNum", "endEventNum", "hasEndEvent", COUNT(1) over() as "gr_cnt" FROM (SELECT "patient.attributes.pcount.0", "patient.attributes.pid", "KM_START", "KM_END", "KM_MAX_DATE", "startEventNum", "endEventNum", "hasEndEvent" FROM (SELECT "patient.attributes.pcount.0", "patient.attributes.pid", "KM_START", CASE WHEN "KM_END" > CURRENT_DATE THEN NULL ELSE "KM_END" END "KM_END", "KM_MAX_DATE", DENSE_RANK() OVER (PARTITION BY "patient.attributes.pid" ORDER BY "KM_START") "startEventNum", CASE WHEN ("KM_END" IS NULL OR "KM_END" > CURRENT_DATE) THEN 0 ELSE DENSE_RANK() OVER (PARTITION BY "patient.attributes.pid", "KM_START" ORDER BY "KM_END") END AS "endEventNum", CASE WHEN (SUM(CASE WHEN "KM_END" <=CURRENT_DATE THEN 1 ELSE 0 END) OVER (PARTITION BY "patient.attributes.pid")) > 0 THEN true ELSE false END AS "hasEndEvent" FROM PatientRequest0 )) WHERE "startEventNum" = 1 AND (("endEventNum" = 1 AND "hasEndEvent" = true) or ("endEventNum" = 0 AND "hasEndEvent" = false))) SELECT DISTINCT DAYS_BETWEEN("KM_START", IFNULL("KM_END", "KM_MAX_DATE")) AS "SurvivalDays", CASE WHEN "KM_END" IS NULL THEN 1 ELSE 0 END AS "Censored", CASE WHEN "KM_END" IS NULL THEN 0 ELSE 1 END AS "Event", "KM_START" AS "Start_Date", IFNULL("KM_END","KM_MAX_DATE") AS "End_Date", "patient.attributes.pid" AS "Patient", ? AS "Series" FROM PatientCount WHERE "gr_cnt" >= 10 GROUP BY "patient.attributes.pid", "KM_START", "KM_END", "KM_MAX_DATE" ORDER BY "SurvivalDays";`, ["text"],
  );
  recordLiteral(
    P("svc/QueryGenSvc.ts", "appendBoxplotSpecificQueries") + " (boxplot template)",
    `with PatientRequest0 as (SELECT P0."person_id" AS "patient.attributes.pid", P0."YEAR_OF_BIRTH" AS "patient.attributes.yearOfBirth", COALESCE(r.concept_name, 'No matching concept') AS "patient.attributes.Gender_concept_name" FROM $$SCHEMA$$."person" P0 LEFT JOIN $$VOCAB_SCHEMA$$."concept" r ON (1=1 AND r.concept_id = P0.gender_concept_id)), PatientCount AS (SELECT COUNT(DISTINCT(PatientRequest0."patient.attributes.pid")) AS "patient.attributes.pcount", PatientRequest0."patient.attributes.pid" AS "patient.attributes.pid", COUNT(1) over(partition by PatientRequest0."patient.attributes.Gender_concept_name") as "gr_cnt" FROM PatientRequest0 GROUP BY PatientRequest0."patient.attributes.Gender_concept_name", PatientRequest0."patient.attributes.pid"), TotalPatientCount AS (SELECT COUNT(DISTINCT PatientCount."patient.attributes.pid") AS "totalpcount" FROM PatientCount WHERE PatientCount."gr_cnt" >= 10), BoxPlot AS (select atab."patient.attributes.Gender_concept_name", count(distinct "patient.attributes.pid") num_entries, MIN(y) MIN_VAL, MEDIAN(ntile_q1) Q1, MEDIAN(y) MEDIAN, MEDIAN(ntile_q3) Q3, max(y) MAX_VAL from (select ifnull(TO_NVARCHAR("patient.attributes.Gender_concept_name" ), 'NoValue') as GroupId, to_double("patient.attributes.yearOfBirth") y, case when "patient.attributes.yearOfBirth" is not NULL and ntile(2) over (partition by ifnull(TO_NVARCHAR("patient.attributes.Gender_concept_name" ), 'NoValue'), case when "patient.attributes.yearOfBirth" is NULL then 0 else 1 end order by "patient.attributes.yearOfBirth" asc) =1 then to_double("patient.attributes.yearOfBirth") end ntile_q1, case when "patient.attributes.yearOfBirth" is not NULL and ntile(2) over (partition by ifnull(TO_NVARCHAR("patient.attributes.Gender_concept_name" ), 'NoValue'), case when "patient.attributes.yearOfBirth" is NULL then 0 else 1 end order by "patient.attributes.yearOfBirth" desc) =1 then to_double("patient.attributes.yearOfBirth") end ntile_q3, * from PatientRequest0) atab group by atab."patient.attributes.Gender_concept_name" having count(distinct "patient.attributes.pid") >= 10 order by atab."patient.attributes.Gender_concept_name") SELECT * FROM BoxPlot FULL JOIN TotalPatientCount ON 1 = 1;`,
  );

  // analytics-svc and config-db statements (see D2E CohortEndpoint, dataset filter, FFHConfig).
  recordLiteral(
    lineOf(`${A}/mri/endpoint/CohortEndpoint.ts`, "TO_NVARCHAR") + " (cohort list, HANA branch)",
    `WITH filtered_cd AS (SELECT COHORT_DEFINITION_ID, COHORT_DEFINITION_NAME, TO_NVARCHAR(COHORT_DEFINITION_DESCRIPTION) AS COHORT_DEFINITION_DESCRIPTION, COHORT_INITIATION_DATE, TO_NVARCHAR(COHORT_DEFINITION_SYNTAX) AS COHORT_DEFINITION_SYNTAX FROM $$RESULT_SCHEMA$$.COHORT_DEFINITION cd WHERE TO_NVARCHAR(cd.COHORT_DEFINITION_SYNTAX) LIKE ? AND TO_NVARCHAR(cd.COHORT_DEFINITION_SYNTAX) LIKE ?), counts AS (SELECT c.COHORT_DEFINITION_ID, COUNT(DISTINCT c.SUBJECT_ID) AS count FROM $$RESULT_SCHEMA$$.COHORT c INNER JOIN filtered_cd cd ON cd.COHORT_DEFINITION_ID = c.COHORT_DEFINITION_ID GROUP BY c.COHORT_DEFINITION_ID) SELECT cd.COHORT_DEFINITION_ID AS "COHORT_DEFINITION_ID", cd.COHORT_DEFINITION_NAME AS "COHORT_DEFINITION_NAME", COALESCE(c.count, 0) AS "count" FROM filtered_cd cd LEFT JOIN counts c ON cd.COHORT_DEFINITION_ID = c.COHORT_DEFINITION_ID LIMIT ? OFFSET ?`,
    ["text", "text", "integer", "integer"],
  );
  recordLiteral(
    lineOf(`${A}/utils/dataset-filter/query-builder.ts`, "FROM DUMMY") + " (dataset filter scope, HANA branch)",
    `SELECT 'CDM' AS "schema_name", (SELECT ar.count_value FROM $$SCHEMA$$.achilles_results ar WHERE ar.analysis_id = 1) AS "total_subjects", (SELECT COUNT(*) FROM $$SCHEMA$$.achilles_results ar WHERE ar.analysis_id = 3 AND YEAR(CURRENT_DATE) - CAST(ar.stratum_1 AS INT) BETWEEN 18 AND 65) AS "age" FROM DUMMY`,
  );
  recordLiteral(
    lineOf(`${A}/mri/endpoint/domain_values_service.ts`, "DATA_QUERY") + " (count wrapper)",
    `WITH DATA_QUERY AS (SELECT DISTINCT ( I."STOP_REASON" ) AS "value" FROM $$SCHEMA$$."drug_exposure" I WHERE I."STOP_REASON" LIKE_REGEXPR 'diab' FLAG 'i') SELECT COUNT(*) AS "valueCount" FROM DATA_QUERY`,
  );
  recordLiteral(
    lineOf(`plugins/functions/_shared/alp-config-utils/src/utils/FFHConfig.ts`, "TO_VARCHAR") + " (next config version)",
    `SELECT TO_VARCHAR(COALESCE(max(TO_INTEGER("Version")),0)+1) as "Version" FROM "ConfigDbModels_Config" WHERE "Id" = ?`,
    ["text"],
  );
  recordLiteral(
    lineOf(`plugins/functions/_shared/alp-config-utils/src/utils/FFHConfig.ts`, "UPSERT") + " (default config upsert)",
    `UPSERT "ConfigDbModels_UserDefaultConfig" ("User", "ConfigType", "ConfigId", "ConfigVersion") VALUES (?,?,?,?) WITH PRIMARY KEY`,
    ["text", "text", "text", "text"],
  );
}

// ---------------------------------------------------------------- 5. CDM config expressions

// The expression-valued config properties, with the placeholder map applied, as the statements
// query-gen would embed them.
function runConfigExpressions() {
  for (const [set, cfg] of Object.entries(CONFIGS)) {
    const config = backendConfig(cfg);
    const pmap: Record<string, string> = new Settings().initAdvancedSettings(config.advancedSettings).getPlaceholderMap();
    const keys = Object.keys(pmap).sort((a, b) => b.length - a.length);
    const subst = (e: string) => {
      let s = e;
      for (const k of keys) s = s.split(k).join(String(pmap[k]));
      return s.replace(/@SEARCH_QUERY/g, "x");
    };
    const walk = (o: any, path: string) => {
      if (!o || typeof o !== "object") return;
      for (const [k, v] of Object.entries<any>(o)) {
        const p = path ? `${path}.${k}` : k;
        if (typeof v === "string" && ["expression", "defaultFilter", "referenceFilter", "referenceExpression"].includes(k)) {
          if (!/\(|\bLIKE|\bSIMILAR|\bCASE\b|\|\|/i.test(v)) continue;
          const body = subst(v);
          const sql = k === "defaultFilter" || k === "referenceFilter"
            ? `SELECT 1 FROM $$SCHEMA$$."t" P0 WHERE ${body}`
            : `SELECT ${body} AS "v" FROM $$SCHEMA$$."t" P0`;
          recordLiteral(`${seedFile} (${set}) config ${p}`, sql);
        } else walk(v, p);
      }
    };
    walk(cfg.cdw.patient, "patient");
  }
}

// ---------------------------------------------------------------- main

await runSpecFiles();
await runMriRequests();
await runSeededConfigs();
runHandPicked();
runConfigExpressions();

const ordered = assignIds();
Deno.writeTextFileSync(args.out, ordered.map((r) => JSON.stringify(r)).join("\n") + "\n");
function git(...a: string[]): string {
  const o = new Deno.Command("git", { args: ["-C", D2E, ...a], stdout: "piped", stderr: "null" }).outputSync();
  return new TextDecoder().decode(o.stdout).trim();
}
const FIX_BRANCHES = [
  "domain-values-search-escape",
  "domain-values-count-hana",
  "dataset-filter-scopes",
  "dbdao-hana-placeholders",
  "censoring-threshold-number",
];
Deno.writeTextFileSync(
  args.out.replace(/\.jsonl$/, ".meta.json"),
  JSON.stringify({
    d2e_commit: git("rev-parse", "HEAD"),
    d2e_base: git("merge-base", "HEAD", "origin/develop"),
    d2e_merged_branches: Object.fromEntries(FIX_BRANCHES.map((b) => [`p-hoffmann/${b}`, git("rev-parse", `origin/p-hoffmann/${b}`)])),
    statements: rows.length,
  }, null, 2) + "\n",
);

const say = (s: string) => Deno.stderr.writeSync(new TextEncoder().encode(s + "\n"));
say(`statements: ${rows.length}, duplicates skipped: ${duplicates}, failed cases: ${failures.length}`);
for (const f of failures) say("  FAIL " + f);
