import { supportedDialects, translate } from "../pkg/index.js";

const caseNest = (n: number) => {
  let s = "1";
  for (let i = 0; i < n; i++) s = `CASE WHEN a = 1 THEN ${s} ELSE 0 END`;
  return `SELECT ${s} FROM t;`;
};
const parenNest = (n: number) => `SELECT ${"(".repeat(n)}1${")".repeat(n)} FROM t;`;

Deno.test("probe", () => {
  for (const [name, gen] of [["paren", parenNest], ["case", caseNest]] as const) {
    for (const target of supportedDialects()) {
      let lo = 1, hi = 510;
      while (lo < hi) {
        const mid = (lo + hi + 1) >> 1;
        try { translate(gen(mid), target); lo = mid; } catch (_e) { hi = mid - 1; }
      }
      console.log(`PROBE ${name} ${target} ${lo}`);
    }
  }
});
