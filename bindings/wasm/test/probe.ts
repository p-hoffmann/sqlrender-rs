import { reinitialize, translateUncheckedForTests } from "../pkg/index.js";

const subq = (n: number) => {
  let s = "SELECT 1 AS a";
  for (let i = 0; i < n; i++) s = `SELECT a FROM (${s}) t${i}`;
  return `${s};`;
};
const union = (n: number) => `${Array(n).fill("SELECT 1 AS a").join(" UNION ALL ")};`;

for (const target of ["postgresql", "oracle", "sqlite", "bigquery"]) {
  for (const [name, gen, max] of [["subquery", subq, 300], ["union", union, 3000]] as const) {
    let lo = 1, hi = max;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      let ok = false;
      try {
        translateUncheckedForTests(gen(mid), target);
        ok = true;
      } catch (_e) { /* overflow or core guard */ }
      if (!ok) await reinitialize().catch(() => {});
      if (ok) lo = mid; else hi = mid - 1;
    }
    console.log(`PROBE ${name} ${target} ${lo}`);
  }
}
