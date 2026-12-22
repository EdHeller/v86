#!/usr/bin/env node
// The WebGPU screen (src/frontend/src/gpu.rs) against the CPU's (render_frame): tests/devices/vga_modes.asm's modes
// (13h, 04h, 12h, 0Dh, 06h, VBE 0x101, 12h panned with a split screen) drawn both ways in Chromium, compared pixel
// by pixel. The GPU draws into a texture of its own (offscreen: headless Chromium can't present a WebGPU canvas)
// and reads it back. Skipped (exit 0) where the browser has no WebGPU adapter.
// Needs nasm, Playwright with Chromium, build/frontend/v86_front.js and build/v86.wasm.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import url from "node:url";
import module from "node:module";
import { execFileSync } from "node:child_process";
import { start } from "../../tools/port/os_server.mjs";

const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const { chromium } = module.createRequire(import.meta.url)("playwright");
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "v86-webgpu-"));
execFileSync("nasm", ["-f", "bin", "-o", path.join(dir, "boot.bin"), path.join(ROOT, "tests/devices/vga_modes.asm")]);
const boot = fs.readFileSync(path.join(dir, "boot.bin"));
fs.rmSync(dir, { recursive: true });

const server = await start(0);
const browser = await chromium.launch({ args: ["--enable-unsafe-webgpu"] });
const page = await browser.newPage();
page.on("console", m => { if(/GPU|error/i.test(m.text())) console.log("console: " + m.text().slice(0, 300)); });
// (a page of the server's origin: a secure context, the front end's module beside it)
await page.goto(`http://127.0.0.1:${server.address().port}/v86.css`);
const result = await page.evaluate(async boot => {
    if(!navigator.gpu || !await navigator.gpu.requestAdapter()) return { skip: "no WebGPU adapter" };
    const front = await import("/build/frontend/v86_front.js");
    await front.default();
    const bytes = async f => new Uint8Array(await (await fetch(f)).arrayBuffer());
    const floppy = new Uint8Array(1474560);
    floppy.set(boot);
    const machine = await front.Machine.create(await bytes("/build/v86.wasm"), {
        memory_size: 32 << 20, bios: await bytes("/bios/seabios.bin"), vga_bios: await bytes("/bios/vgabios.bin"), fda: floppy,
    });
    const gpu = await front.GpuScreen.create({}, true);
    const out = [];
    let ok = true;
    async function check(mark)
    {
        const [width, height] = machine.screen_size();
        machine.gpu_draw(gpu, {});
        const drawn = new Uint8Array(await gpu.read_back());
        machine.screen_refresh();
        const expected = machine.render_frame();
        let differ = 0;
        for(let i = 0; i < width * height; i++)
        {
            for(let c = 0; c < 3; c++) if(drawn[4 * i + c] !== expected[4 * i + c]) { differ++; break; }
        }
        out.push(`${mark}: ${width}x${height}, ${differ} pixels differ`);
        ok = ok && differ === 0 && expected.length === 4 * width * height;
    }
    const t0 = Date.now();
    let serial = "", seen = "";
    while(Date.now() - t0 < 120000 && seen.length < 7)
    {
        const wait = machine.run_slice();
        serial += new TextDecoder().decode(machine.take_serial());
        for(const mark of "ABCDEFG")
        {
            if(serial.includes(mark) && !seen.includes(mark)) { seen += mark; await check(mark); }
        }
        await new Promise(r => setTimeout(r, wait > 0 ? Math.min(wait, 10) : 0));
    }
    if(seen.length < 7) { ok = false; out.push("marks seen: " + JSON.stringify(seen)); }
    return { ok, out };
}, [...boot]);
await browser.close();
server.close();
if(result.skip) { console.log("skipped: " + result.skip); process.exit(0); }
for(const line of result.out) console.log(line);
console.log(result.ok ? "ok: every mode drawn by WebGPU as on the CPU" : "FAIL: the WebGPU screen differs");
process.exit(result.ok ? 0 : 1);
