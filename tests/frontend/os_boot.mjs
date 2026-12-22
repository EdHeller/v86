#!/usr/bin/env node
// Boot regressions of whole systems: the profiles that were fixed on this branch, booted on the site's page with
// tools/port/os_check.mjs (release core and BIOS; images from images/ or i.copy.sh, cached in images/upstream/).
// Each must get the verdict ok, and where given, show its marker (text on the screen) or enough colours.
//   ENGINE=js  the JavaScript emulator instead of the Rust front end
//   SECS       seconds per profile (default 210: Icaros reaches its desktop after 150 to 200 s), JOBS (default 4)
//   ONLY=a,b   only these profiles
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import url from "node:url";

const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const ENGINE = process.env.ENGINE === "js" ? "js" : "rust";
const OUT = ROOT + "build/os-boot";

const CASES = {
    // the 16-bit instruction pointer wrapped on every instruction above 64k (Plan 9's switch to real mode)
    "9legacy": { text: "init: starting /bin/rc" },
    // CR3's low bits (the PDPT), double faults, the MP table without an APIC
    "openbsd-boot": { text: "login:" },
    // ACPI on: without it the screen stays blank
    "icaros": { colours: 500 },
    // PIT counter reads closer than the clock's resolution: a division by zero in its delay calibration
    "386bsd": { not_text: "trap 18" },
    // states of an older v86 (JS state[56]/[57], APIC lists); a state with less memory than the profile
    "haiku": { colours: 16 },
    "windows-me": { colours: 16 },
    // a whole-file .zst image
    "forthos": {},
    // split images of 4 GB and more
    "archhurd": {},
    // x86_64 (cpu_type) on the Rust front end: the 64-bit core (images/TempleOS.ISO, not on i.copy.sh)
    "templeos": { colours: 8 },
    // over a slow network (every image 1.5 s late): the guest's clock stops while it waits for a remote disk, else
    // Fiwix's driver times out ("timeout on hard disk", no root filesystem)
    "fiwix": { text: "(root):~#", delay_ms: 1500 },
};
const ids = process.env.ONLY ? process.env.ONLY.split(",") : Object.keys(CASES);

// (the profiles with a network delay in a run of their own: the delay is the image server's)
const results = {};
for(const delay of new Set(ids.map(id => (CASES[id] || {}).delay_ms || 0)))
{
    const group = ids.filter(id => ((CASES[id] || {}).delay_ms || 0) === delay);
    const out = OUT + (delay ? "-delay" : "");
    fs.rmSync(out + "/" + ENGINE, { recursive: true, force: true });
    const run = spawnSync(process.execPath, [ROOT + "tools/port/os_check.mjs", ...group], {
        env: { ...process.env, OUT: out, DELAY_MS: String(delay), SECS: process.env.SECS || "210", JOBS: process.env.JOBS || "4" },
        stdio: ["ignore", "inherit", "inherit"],
    });
    if(run.status !== 0) console.log("os_check exited with", run.status);
    Object.assign(results, JSON.parse(fs.readFileSync(out + "/" + ENGINE + "/results.json", "utf8")));
}
let failed = 0;
for(const id of ids)
{
    const r = results[id], c = CASES[id] || {};
    const text = r ? (r.text || "").split(/\s+/).join(" ") : "";
    const why = !r ? "no result" :
        r.verdict !== "ok" ? r.verdict + ": " + (r.why || "") :
        c.text && !text.includes(c.text) ? "missing on the screen: " + c.text :
        c.not_text && text.includes(c.not_text) ? "on the screen: " + c.not_text :
        c.colours && !(r.graphical && r.colours >= c.colours) ? "screen: " + (r.graphical ? r.colours + " colours" : "text") :
        "";
    console.log((why ? "FAIL " : "ok   ") + id.padEnd(14) + why);
    if(why) failed++;
}
console.log(failed ? failed + " of " + ids.length + " failed" : "all " + ids.length + " passed");
process.exit(failed ? 1 : 0);
