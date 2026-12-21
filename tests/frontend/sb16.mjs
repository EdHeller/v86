#!/usr/bin/env node
// The Rust front end's sound (src/frontend/src/sound.rs): tests/devices/sb16.asm on a floppy drives the core's SB16
// and the front end takes the samples as the page would (dac_take), with the same expectations as
// tests/devices/sb16.js: the serial output, 256 samples of a ramp on both channels, the DAC on, the rate. The PC
// speaker's tone is read from the core's events too: the guest programs counter 2 (1000 Hz, mode 3) and opens the
// gate. Needs nasm, build/frontend/v86_front.js and build/v86.wasm.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import timers from "node:timers";
import url from "node:url";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "sb16-"));
const bin = path.join(dir, "sb16.bin");
execFileSync("nasm", ["-f", "bin", "-o", bin, ROOT + "tests/devices/sb16.asm"]);
const image = new Uint8Array(1474560);
image.set(fs.readFileSync(bin));
const EXPECTED = "AA 04 05 A5 33 43 4F A0 50 A5 02 22 21 20 Z";

const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });
const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
    memory_size: 32 << 20,
    bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
    vga_bios: fs.readFileSync(ROOT + "bios/vgabios.bin"),
    fda: image,
});

let serial = "", dac_on = false, rate = 0, done_at = 0, last_request = 0;
const samples = [[], []];
const t0 = Date.now();
while(Date.now() - t0 < 60000)
{
    const wait = machine.run_slice();
    serial += new TextDecoder().decode(machine.take_serial());
    const [, dac, r] = machine.sound_state();
    if(dac) dac_on = true;
    if(r) rate = r;
    // (as src/browser/speaker.js asks: every 10 ms)
    if(Date.now() - last_request >= 10)
    {
        last_request = Date.now();
        const s = machine.dac_take();
        const n = s.length / 2;
        samples[0].push(...s.subarray(0, n));
        samples[1].push(...s.subarray(n));
    }
    if(!done_at && serial.endsWith("Z")) done_at = Date.now();
    if(done_at && Date.now() - done_at > 100) break;
    if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
    else await new Promise(r => timers.setImmediate(r));
}
fs.rmSync(dir, { recursive: true });

const failures = [];
const out = serial.slice(serial.indexOf("AA"));
if(out !== EXPECTED) failures.push(`serial "${out}", expected "${EXPECTED}"`);
if(samples[0].length !== 256 || samples[1].length !== 256) failures.push(`${samples[0].length}/${samples[1].length} samples, expected 256`);
for(let i = 0; i < Math.min(256, samples[0].length); i++)
{
    const want = Math.fround(Math.min(1, Math.max(-1, i / 127.5 - 1)));
    if(samples[0][i] !== want || samples[1][i] !== want) { failures.push(`sample ${i}: ${samples[0][i]}, ${samples[1][i]}, expected ${want}`); break; }
}
if(!dac_on) failures.push("the DAC was never on");
if(Math.abs(rate - 1000000 / (256 - 0xA6)) > 1e-6) failures.push(`rate ${rate}`);
if(failures.length) { console.log("FAIL\n" + failures.join("\n")); process.exit(1); }
console.log("ok: sb16 (" + out + ", " + samples[0].length + " samples at " + rate.toFixed(1) + " Hz)");

// the PC speaker
const beep_dir = fs.mkdtempSync(path.join(os.tmpdir(), "pcspeaker-"));
execFileSync("nasm", ["-f", "bin", "-o", path.join(beep_dir, "b.bin"), ROOT + "tests/frontend/pcspeaker.asm"]);
const beep_image = new Uint8Array(1474560);
beep_image.set(fs.readFileSync(path.join(beep_dir, "b.bin")));
fs.rmSync(beep_dir, { recursive: true });
const beeper = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
    memory_size: 32 << 20,
    bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
    vga_bios: fs.readFileSync(ROOT + "bios/vgabios.bin"),
    fda: beep_image,
});
let beep_serial = "", tone = 0;
const t1 = Date.now();
while(Date.now() - t1 < 60000 && !/Z$/.test(beep_serial))
{
    const wait = beeper.run_slice();
    beep_serial += new TextDecoder().decode(beeper.take_serial());
    tone = beeper.sound_state()[0];
    if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
    else await new Promise(r => timers.setImmediate(r));
}
if(Math.abs(tone - 1000.15) > 0.1) { console.log("FAIL\nthe PC speaker's tone: " + tone + " Hz, expected 1000.15"); process.exit(1); }
console.log("ok: the PC speaker plays " + tone.toFixed(2) + " Hz");
