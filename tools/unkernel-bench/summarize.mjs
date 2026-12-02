// Medians per emulator from a JSONL file of runs (uk-alpine.mjs / v86-alpine.mjs output).
//   node summarize.mjs logs/linux.jsonl
import fs from "node:fs";
import { WORKLOADS, median } from "./workloads.mjs";
const runs = fs.readFileSync(process.argv[2], "utf8").split("\n").filter(l => l.startsWith("{")).map(l => JSON.parse(l));
const emus = [...new Set(runs.map(r => r.emu))];
const keys = ["boot", ...WORKLOADS.map(w => w[0])];
const med = (emu, k) => median(runs.filter(r => r.emu === emu).map(r => r[k]));
const ref = emus.find(e => e.startsWith("unkernel"));
console.log(`| Workload | ${emus.map(e => `${e} (n=${runs.filter(r => r.emu === e).length})`).join(" | ")} |`);
console.log(`|---|${emus.map(() => "---:").join("|")}|`);
for(const k of keys)
{
    const u = med(ref, k);
    console.log(`| ${k} | ${emus.map(e => { const m = med(e, k); return e === ref ? `${m.toFixed(2)} s` : `${m.toFixed(2)} s (${(m / u).toFixed(1)}x)`; }).join(" | ")} |`);
}
console.log("\nspread (min-max) per emulator:");
for(const e of emus) console.log(e, keys.map(k => { const xs = runs.filter(r => r.emu === e).map(r => r[k]); return `${k} ${Math.min(...xs).toFixed(2)}-${Math.max(...xs).toFixed(2)}`; }).join("; "));
