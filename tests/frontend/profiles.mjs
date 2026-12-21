#!/usr/bin/env node
// The site's profiles (src/browser/main.js) on the page's default engine, the Rust front end (src/browser/rust_v86.js),
// for every profile whose images are in images/: each boots to what the JavaScript emulator shows (its prompt, its
// boot menu, or a drawn graphical screen), with no page errors. PAGE=index.html checks the built page
// (build/v86_all.js) in place of debug.html; ENGINE=js runs the JavaScript emulator (engine=js) instead, for comparison.
// Serves the repository on a local port.
// Needs Playwright with Chromium, build/frontend/v86_front.js, build/v86-debug.wasm (debug.html) or build/v86.wasm.
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import url from "node:url";
import module from "node:module";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const { chromium } = module.createRequire(import.meta.url)("playwright");
const PAGE = process.env.PAGE || "debug.html";
const ENGINE = process.env.ENGINE === "js" ? "&engine=js" : "";

const PROFILES = [
    ["freedos", /^A:\\>/m],
    ["windows1", "canvas"],
    ["linux26", /^\/root%/m],
    ["linux4", /^~%/m],
    ["buildroot", /^~%/m],
    ["buildroot6", /^~%/m],
    ["tinycore", /BIOS default device boot in/],
];

const TYPES = { ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".wasm": "application/wasm", ".css": "text/css" };
const server = http.createServer((request, response) =>
{
    const file = path.join(ROOT, decodeURIComponent(new URL(request.url, "http://x").pathname));
    if(!file.startsWith(ROOT) || !fs.existsSync(file) || !fs.statSync(file).isFile()) { response.writeHead(404); response.end(); return; }
    const type = TYPES[path.extname(file)] || "application/octet-stream";
    const size = fs.statSync(file).size;
    const range = /^bytes=(\d+)-(\d+)$/.exec(request.headers.range || "");
    if(range)
    {
        const start = +range[1], end = Math.min(+range[2], size - 1);
        response.writeHead(206, { "Content-Type": type, "Content-Range": `bytes ${start}-${end}/${size}`, "Content-Length": end - start + 1 });
        fs.createReadStream(file, { start, end }).pipe(response);
        return;
    }
    response.writeHead(200, { "Content-Type": type, "Content-Length": size });
    if(request.method === "HEAD") { response.end(); return; }
    fs.createReadStream(file).pipe(response);
});
await new Promise(r => server.listen(0, "127.0.0.1", r));
const base = "http://127.0.0.1:" + server.address().port + "/";

const browser = await chromium.launch();
let failed = 0;
for(const [id, expect] of PROFILES)
{
    const page = await browser.newPage({ viewport: { width: 1024, height: 768 } });
    const errors = [];
    page.on("pageerror", e => errors.push(e.message));
    const t0 = Date.now();
    try
    {
        await page.goto(base + PAGE + "?profile=" + id + ENGINE);
        if(expect === "canvas")
        {
            await page.waitForFunction(() =>
            {
                const c = document.querySelector("#screen_container canvas");
                if(!c || c.style.display === "none" || !c.width) return false;
                const d = c.getContext("2d").getImageData(0, 0, c.width, c.height).data;
                let lit = 0;
                for(let i = 0; i < d.length; i += 4) if(d[i] | d[i + 1] | d[i + 2]) lit++;
                return lit > c.width * c.height / 4;
            }, null, { timeout: 120000, polling: 500 });
        }
        else
        {
            await page.waitForFunction(p => new RegExp(p, "m").test(document.querySelector("#screen_container > div").textContent),
                // (the JavaScript emulator's text screen has no line breaks: no line anchors then)
                ENGINE ? expect.source.replace(/^\^/, "") : expect.source, { timeout: 120000, polling: 200 });
        }
        if(PAGE === "debug.html" && !ENGINE && !await page.evaluate(() => !!(window.emulator && window.emulator.emulator && window.emulator.emulator.constructor.name === "V86")))
        {
            throw new Error("the page's emulator is not the Rust front end");
        }
        if(errors.length) throw new Error("page errors: " + errors.join("; "));
        console.log(`ok: ${id} (${((Date.now() - t0) / 1000).toFixed(1)} s)`);
    }
    catch(e)
    {
        failed++;
        const text = await page.evaluate(() => document.querySelector("#screen_container > div").textContent).catch(() => "");
        console.log(`FAIL: ${id}: ${e.message.split("\n")[0]}\n` + text.trimEnd().split("\n").slice(-6).join("\n"));
    }
    await page.close();
}
await browser.close();
server.close();
console.log(failed ? failed + " profiles failed" : "ok: " + PROFILES.length + " profiles boot on " + (ENGINE ? "the JavaScript emulator" : "the Rust front end") + " (" + PAGE + ")");
process.exit(failed ? 1 : 0);
