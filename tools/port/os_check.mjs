#!/usr/bin/env node
// Boots the site's profiles (src/browser/main.js) on debug.html, with the release core and BIOS as the site's
// index.html has them (debug.html's debug builds are slower and stop at their debug assertions), images through
// tools/port/os_server.mjs (images/, else downloaded from i.copy.sh), and records per profile: page errors, console
// errors, the instruction count, the
// screen (text, or graphical with its size and how many colours it shows), a screenshot, and a verdict:
//   fail   a page error, a download error, a known failure on the screen (no bootable device, a kernel panic, ...),
//          or the CPU stopped (no instructions in the last seconds while the screen is still the BIOS's)
//   ok     none of those, and the screen left the BIOS (text other than SeaBIOS's, or a graphical mode)
//   check  none of those, but still on the BIOS's text: look at the screenshot
// Usage: NODE_USE_ENV_PROXY=1 node tools/port/os_check.mjs [ids...]   (default: every profile)
//   SECS (default 45) how long each profile runs; JOBS (default 3) at once; ENGINE=js the JavaScript emulator;
//   OUT (default build/os-check) where results.json and the screenshots go; DEBUG_BUILDS=1 keeps debug.html's
//   debug core and BIOS.
import fs from "node:fs";
import module from "node:module";
import url from "node:url";
import { start, stats } from "./os_server.mjs";

const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const { chromium } = module.createRequire(import.meta.url)("playwright");
const SECS = +(process.env.SECS || 45);
const JOBS = +(process.env.JOBS || 3);
const ENGINE = process.env.ENGINE === "js" ? "js" : "rust";
const OUT = (process.env.OUT || ROOT + "build/os-check") + "/" + ENGINE;
fs.mkdirSync(OUT, { recursive: true });

// every profile id of main.js (the oses list)
const src = fs.readFileSync(ROOT + "src/browser/main.js", "utf8");
const list = src.slice(src.indexOf("const oses = ["));
const all = [...list.slice(0, list.indexOf("\n    ];")).matchAll(/^ {12}id: "([^"]+)"/gm)].map(m => m[1]);
const ids = process.argv.slice(2).length ? process.argv.slice(2) : all;

const FAILURES = [/No bootable device/i, /Boot failed/i, /Kernel panic/i, /could not read the boot disk/i,
    /\bpanic\b/i, /Fatal exception/i, /General Protection/i, /Invalid opcode/i, /Abnormal program termination/i,
    /Missing operating system/i, /Non-System disk/i, /Error loading operating system/i, /triple fault/i];

const server = await start(0);
const base = `http://127.0.0.1:${server.address().port}/debug.html`;
const browser = await chromium.launch();
const results = fs.existsSync(OUT + "/results.json") ? JSON.parse(fs.readFileSync(OUT + "/results.json", "utf8")) : {};

async function check(id)
{
    const page = await browser.newPage({ viewport: { width: 1100, height: 900 } });
    if(!process.env.DEBUG_BUILDS)
    {
        // (the release builds instead of debug.html's: build/v86-debug.wasm, build/v64-debug.wasm (the JavaScript
        // emulator's), bios/seabios-debug.bin, ...)
        await page.route(/\/(build\/v(86|64)-debug\.wasm|bios\/(sea|vga)bios-debug\.bin)(\?.*)?$/, route => {
            const file = new URL(route.request().url()).pathname.replace("-debug", "");
            route.fulfill({ path: ROOT + file.slice(1), headers: { "access-control-allow-origin": "*" } });
        });
    }
    const errors = [], console_errors = [];
    page.on("pageerror", e => errors.push(e.message));
    const missing = [];
    page.on("response", res => { if(res.status() === 404) missing.push(new URL(res.url()).pathname); });
    page.on("console", m => { if(m.type() === "error") console_errors.push(m.text().slice(0, 200)); });
    const t0 = Date.now();
    const r = { id, engine: ENGINE };
    try
    {
        await page.goto(`${base}?profile=${id}${ENGINE === "js" ? "&engine=js" : ""}`, { timeout: 60000 });
        const counts = [];
        for(let t = 0; t < SECS; t += 5)
        {
            await page.waitForTimeout(5000);
            counts.push(await page.evaluate(() => window.emulator && window.emulator.get_instruction_counter ? window.emulator.get_instruction_counter() >>> 0 : 0));
        }
        Object.assign(r, await page.evaluate(() => {
            const text = (document.querySelector("#screen_container > div") || {}).textContent || "";
            const canvas = document.querySelector("#screen_container canvas");
            const graphical = !!canvas && canvas.style.display !== "none" && canvas.width > 0;
            let colours = 0;
            if(graphical)
            {
                const c = document.createElement("canvas");
                c.width = 64; c.height = 48;
                const x = c.getContext("2d");
                x.drawImage(canvas, 0, 0, 64, 48);
                const d = x.getImageData(0, 0, 64, 48).data;
                const seen = new Set();
                for(let i = 0; i < d.length; i += 4) seen.add(d[i] << 16 | d[i + 1] << 8 | d[i + 2]);
                colours = seen.size;
            }
            return { text: graphical ? "" : text.slice(0, 4000), graphical, size: graphical ? [canvas.width, canvas.height] : null, colours };
        }));
        r.instructions = counts;
        r.stopped = counts.length > 2 && counts[counts.length - 1] === counts[counts.length - 3];
        await page.locator("#screen_container").screenshot({ path: `${OUT}/${id}.png`, timeout: 10000 }).catch(() => page.screenshot({ path: `${OUT}/${id}.png` }));
    }
    catch(e)
    {
        errors.push("runner: " + e.message.slice(0, 200));
    }
    r.errors = errors;
    // (missing files: the page's optional ones aside)
    r.missing = missing.filter(p => !/favicon|\.png$|manifest|capstone|libwabt/.test(p));
    r.console_errors = console_errors.filter(e => !/relay|websocket|ERR_TUNNEL|net::|favicon|xterm|Failed to load resource/i.test(e)).slice(0, 5);
    r.seconds = Math.round((Date.now() - t0) / 1000);
    const failure = FAILURES.find(f => f.test(r.text || ""));
    const bios_only = !r.graphical && /SeaBIOS|Booting from|iPXE/.test(r.text || "") && (r.text || "").replace(/\s+/g, " ").length < 600;
    if(errors.length) r.verdict = "fail", r.why = errors[0];
    else if(r.missing.length) r.verdict = "fail", r.why = "missing: " + r.missing.join(" ");
    else if(r.console_errors.some(e => /download|not found|404|failed to load/i.test(e))) r.verdict = "fail", r.why = r.console_errors[0];
    else if(failure) r.verdict = "fail", r.why = "screen: " + failure.source;
    else if(r.stopped && bios_only) r.verdict = "fail", r.why = "stopped on the BIOS screen";
    else if(r.graphical && r.colours <= 1) r.verdict = "check", r.why = "a blank graphical screen";
    else if(bios_only) r.verdict = "check", r.why = "still on the BIOS screen";
    else r.verdict = "ok";
    await page.close();
    return r;
}

let next = 0;
async function worker()
{
    while(next < ids.length)
    {
        const id = ids[next++];
        const r = await check(id);
        results[id] = r;
        fs.writeFileSync(OUT + "/results.json", JSON.stringify(results, null, 1));
        console.log(`${r.verdict.padEnd(5)} ${id.padEnd(22)} ${r.seconds}s ${r.graphical ? "gfx " + r.size.join("x") + " " + r.colours + "c" : "text"} ${r.why || ""}`.slice(0, 200));
    }
}
await Promise.all(Array.from({ length: JOBS }, worker));
await browser.close();
server.close();
console.log(`downloaded ${(stats.bytes / 1e6).toFixed(0)} MB; upstream errors: ${[...stats.errors].map(([n, e]) => n + " " + e).join(", ") || "none"}`);
const counts = {};
for(const r of Object.values(results)) counts[r.verdict] = (counts[r.verdict] || 0) + 1;
console.log(counts);
