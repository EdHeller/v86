#!/usr/bin/env node
// rust.html (the Rust front end's page) in headless Chromium: buildroot boots to its shell on the text screen,
// a command typed with the browser's key events runs, its output shows on the page. Serves the repository on a
// local port. Needs Playwright with Chromium, build/frontend/v86_front.js and build/v86.wasm.
// SCREENSHOT=file.png saves the page at the end. RELAY=1: the page's network through a WebSocket relay (rust.html
// relay=...), which the test serves in the page (tests/frontend/peer.mjs answers ARP and pings), and the guest pings.
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import url from "node:url";
import module from "node:module";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const { chromium } = module.createRequire(import.meta.url)("playwright");
import { peer, counts } from "./peer.mjs";
const RELAY = !!process.env.RELAY;

const TYPES = { ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".wasm": "application/wasm" };
const server = http.createServer((request, response) =>
{
    const file = path.join(ROOT, decodeURIComponent(new URL(request.url, "http://x").pathname));
    if(!file.startsWith(ROOT) || !fs.existsSync(file) || !fs.statSync(file).isFile()) { response.writeHead(404); response.end(); return; }
    response.writeHead(200, { "Content-Type": TYPES[path.extname(file)] || "application/octet-stream" });
    fs.createReadStream(file).pipe(response);
});
await new Promise(r => server.listen(0, "127.0.0.1", r));
const base = "http://127.0.0.1:" + server.address().port + "/";

const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 800, height: 600 } });
const errors = [];
page.on("pageerror", e => errors.push(e.message));
if(RELAY) await page.routeWebSocket("ws://relay.test/", ws => {
    ws.onMessage(message => { for(const reply of peer(new Uint8Array(message))) ws.send(Buffer.from(reply)); });
});
let ok = false;
try
{
    const t0 = Date.now();
    await page.goto(base + "rust.html?autostart=1" + (RELAY ? "&relay=ws://relay.test/" : ""));
    await page.waitForFunction(() => window.machine && /^~%$/m.test(document.getElementById("text").textContent), null, { timeout: 120000, polling: 100 });
    console.log("shell on the page after " + ((Date.now() - t0) / 1000).toFixed(1) + " s");
    // (the sound's WebAudio graph, its timer running since the start)
    if(!await page.evaluate(() => !!(window.sound && window.sound.context))) throw new Error("no sound");
    // (the SB16 mixer's settings applied to the graph: Machine.mixer_state, ten numbers)
    if(!await page.evaluate(() => window.sound.mixer_state.split(",").length === 10)) throw new Error("no mixer settings");
    await page.focus("#screen");
    // (with Shift held as a person does: keyboard.type sends the characters' keys without it)
    const SHIFTED = { "O": "KeyO", "K": "KeyK", "$": "Digit4", "(": "Digit9", ")": "Digit0", "+": "Equal" };
    for(const c of "echo O$((40+2))K")
    {
        if(SHIFTED[c]) await page.keyboard.press("Shift+" + SHIFTED[c]);
        else await page.keyboard.type(c);
    }
    await page.keyboard.press("Enter");
    await page.waitForFunction(() => /^O42K$/m.test(document.getElementById("text").textContent), null, { timeout: 30000, polling: 100 });
    console.log("ok: typed in the page, the output on its screen");
    // the state: saved, then the screen cleared, then restored (the output back)
    const size = await page.evaluate(async () => {
        const state = await window.save_state();
        window.saved = state;
        return state.length;
    });
    await page.keyboard.type("clear\n");
    await page.waitForFunction(() => !/O42K/.test(document.getElementById("text").textContent), null, { timeout: 30000, polling: 100 });
    await page.evaluate(() => window.restore_state(window.saved));
    await page.waitForFunction(() => /^O42K$/m.test(document.getElementById("text").textContent), null, { timeout: 30000, polling: 100 });
    await page.keyboard.type("echo ok\n");
    await page.waitForFunction(() => /^ok$/m.test(document.getElementById("text").textContent), null, { timeout: 30000, polling: 100 });
    console.log(`ok: saved (${(size / 1e6).toFixed(1)} MB), cleared, restored: the output back and the shell answers`);
    if(RELAY)
    {
        await page.keyboard.type("ifconfig eth0 10.0.2.15 up; ping -c 2 10.0.2.1\n");
        await page.waitForFunction(() => /2 packets transmitted, 2 received/.test(document.getElementById("text").textContent), null, { timeout: 30000, polling: 100 });
        console.log(`ok: pinged through the relay (${counts.arp_requests} ARP requests, ${counts.pings} pings)`);
    }
    ok = true;
}
catch(e)
{
    console.log("FAIL: " + e.message.split("\n")[0] + (errors.length ? "\npage errors: " + errors.join("; ") : ""));
    console.log(await page.evaluate(() => document.getElementById("text").textContent).catch(() => ""));
}
if(process.env.SCREENSHOT) await page.screenshot({ path: process.env.SCREENSHOT });
await browser.close();
server.close();
process.exit(ok ? 0 : 1);
