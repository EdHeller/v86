#!/usr/bin/env node
// The page's serial console in xterm.js (src/browser/main.js loads build/xterm.js, then
// set_serial_container_xtermjs): on the Rust front end (src/browser/rust_v86.js, through src/browser/serial.js
// SerialAdapterXtermJS) as on the JavaScript emulator (ENGINE=js). Buildroot's shell on ttyS0 shows in the terminal,
// a command typed into it runs and its output shows there; no page errors. PAGE=index.html: the built page.
// Skipped without build/xterm.js (make build/xterm.js). Needs Playwright with Chromium.
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import url from "node:url";
import module from "node:module";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
if(!fs.existsSync(ROOT + "build/xterm.js")) { console.log("skipped: no build/xterm.js"); process.exit(0); }
const { chromium } = module.createRequire(import.meta.url)("playwright");
const TYPES = { ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".wasm": "application/wasm", ".css": "text/css" };
const server = http.createServer((request, response) =>
{
    const file = path.join(ROOT, decodeURIComponent(new URL(request.url, "http://x").pathname));
    if(!file.startsWith(ROOT) || !fs.existsSync(file) || !fs.statSync(file).isFile()) { response.writeHead(404); response.end(); return; }
    response.writeHead(200, { "Content-Type": TYPES[path.extname(file)] || "application/octet-stream" });
    fs.createReadStream(file).pipe(response);
});
await new Promise(r => server.listen(0, "127.0.0.1", r));
const PAGE = process.env.PAGE || "debug.html";
const ENGINE = process.env.ENGINE === "js" ? "&engine=js" : "";
const browser = await chromium.launch();
const page = await browser.newPage();
const errors = [];
page.on("pageerror", e => errors.push(e.message));
const terminal = () => page.evaluate(() => (document.querySelector("#terminal .xterm-rows") || {}).textContent || "");
let ok = false;
try
{
    await page.goto(`http://127.0.0.1:${server.address().port}/${PAGE}?profile=buildroot${ENGINE}`);
    await page.waitForFunction(() => /~%/.test((document.querySelector("#terminal .xterm-rows") || {}).textContent || ""), null, { timeout: 120000 });
    await page.click("#terminal");
    await page.keyboard.type("echo serial-$((6*7))");
    await page.keyboard.press("Enter");
    await page.waitForFunction(() => /serial-42/.test(document.querySelector("#terminal .xterm-rows").textContent), null, { timeout: 30000 });
    if(errors.length) throw new Error("page errors: " + errors.join("; "));
    ok = true;
}
catch(e)
{
    console.error("FAIL:", e.message, "\n", JSON.stringify((await terminal()).slice(-300)));
}
await browser.close();
server.close();
if(ok) console.log("ok: the serial console in xterm.js (" + PAGE + (ENGINE ? ", engine=js" : ", Rust front end") + ")");
process.exit(ok ? 0 : 1);
