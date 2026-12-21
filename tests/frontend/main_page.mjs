#!/usr/bin/env node
// debug.html (src/browser/main.js, the page index.html is built from) with engine=rust: main.js on the Rust front end
// through src/browser/rust_v86.js. Buildroot boots to its shell on the page's text screen, a command typed with the
// browser's keys runs, a file sent to /mnt is read, the sound's WebAudio graph exists (with the mixer's settings), then a saved state is restored. Serves the repository on a local
// port. Needs Playwright with Chromium, build/frontend/v86_front.js, build/v86-debug.wasm and images/buildroot-bzimage68.bin.
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import url from "node:url";
import module from "node:module";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const { chromium } = module.createRequire(import.meta.url)("playwright");

const TYPES = { ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".wasm": "application/wasm" };
const ranged = {};
const server = http.createServer((request, response) =>
{
    const file = path.join(ROOT, decodeURIComponent(new URL(request.url, "http://x").pathname));
    if(!file.startsWith(ROOT) || !fs.existsSync(file) || !fs.statSync(file).isFile()) { response.writeHead(404); response.end(); return; }
    const type = TYPES[path.extname(file)] || "application/octet-stream";
    const size = fs.statSync(file).size;
    // (range requests: the remote disk images, src/frontend/src/ide.rs; HEAD: their size)
    const range = /^bytes=(\d+)-(\d+)$/.exec(request.headers.range || "");
    if(range)
    {
        const start = +range[1], end = Math.min(+range[2], size - 1);
        ranged[request.url] = (ranged[request.url] || 0) + end - start + 1;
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
const page = await browser.newPage({ viewport: { width: 1024, height: 768 } });
const errors = [];
page.on("pageerror", e => errors.push(e.message));
let ok = false;
const screen_text = () => page.evaluate(() => document.querySelector("#screen_container > div").textContent);
const wait_text = (pattern, timeout) => page.waitForFunction(p => new RegExp(p, "m").test(document.querySelector("#screen_container > div").textContent),
    pattern.source, { timeout, polling: 100 });
try
{
    const t0 = Date.now();
    await page.goto(base + "debug.html?profile=buildroot6&engine=rust");
    await wait_text(/^~%/, 180000);
    console.log("shell after", Date.now() - t0, "ms");
    if(!await page.evaluate(() => window.emulator.is_running())) throw new Error("not running");
    // (the sound's WebAudio graph, with the SB16 mixer's settings applied: Machine.mixer_state, ten numbers;
    // src/frontend/src/v86api.rs start_sound, play_sound)
    const mixer = await page.evaluate(() => window.emulator.audio_mixer_state());
    if(typeof mixer !== "string") throw new Error("no sound");
    if(mixer.split(",").length !== 10) throw new Error("no mixer settings: " + mixer);
    // the browser's keys
    // (Playwright's type() doesn't hold Shift for symbols, so the shifted key is pressed as a chord)
    await page.keyboard.type("echo 42");
    await page.keyboard.press("Shift+KeyX");
    await page.keyboard.press("Enter");
    await wait_text(/^42X/, 20000);
    // main.js's buttons: a file to /mnt (9p), the instruction counter, save and restore
    await page.evaluate(() => window.emulator.create_file("/hello.txt", new TextEncoder().encode("from the page\n")));
    await page.evaluate(() => window.emulator.keyboard_send_text("cat /mnt/hello.txt\n"));
    await wait_text(/^from the page/, 20000);
    const counter = await page.evaluate(() => window.emulator.get_instruction_counter());
    if(!(counter > 0)) throw new Error("instruction counter " + counter);
    const saved = await page.evaluate(async () => { window.saved = await window.emulator.save_state(); return window.saved.byteLength; });
    await page.evaluate(() => window.emulator.keyboard_send_text("clear\n"));
    await page.waitForFunction(() => !/from the page/.test(document.querySelector("#screen_container > div").textContent), null, { timeout: 20000 });
    await page.evaluate(() => window.emulator.restore_state(window.saved));
    await wait_text(/^from the page/, 20000);
    await page.evaluate(() => window.emulator.keyboard_send_text("echo restored\n"));
    await wait_text(/^restored/, 20000);
    console.log("state", saved, "bytes; instructions", counter);
    // a hard disk image read as the guest needs it (hda.url: async, its size from a HEAD request)
    await page.goto(base + "debug.html?profile=custom&hda.url=images/msdos622.img&engine=rust");
    await wait_text(/^C:\\>/, 120000);
    const image = "/images/msdos622.img", image_size = fs.statSync(ROOT + image).size;
    console.log(`hda by url: ${ranged[image] || 0} of ${image_size} bytes read`);
    if(!(ranged[image] > 0 && ranged[image] < image_size / 4)) throw new Error("hda.url: " + (ranged[image] || 0) + " bytes in range requests");
    if(process.env.SCREENSHOT) await page.screenshot({ path: process.env.SCREENSHOT });
    if(errors.length) throw new Error("page errors: " + errors.join("; "));
    ok = true;
}
catch(e)
{
    console.log(e.message);
    console.log((await screen_text().catch(() => "")).trimEnd().split("\n").slice(-12).join("\n"));
    if(errors.length) console.log("page errors:", errors);
}
await browser.close();
server.close();
console.log(ok ? "ok" : "FAILED");
process.exit(ok ? 0 : 1);
