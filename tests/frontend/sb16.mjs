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

let first_mixer = null;
let serial = "", dac_on = false, rate = 0, done_at = 0, last_request = 0;
const samples = [[], []];
const t0 = Date.now();
while(Date.now() - t0 < 60000)
{
    const wait = machine.run_slice();
    serial += new TextDecoder().decode(machine.take_serial());
    if(!first_mixer) first_mixer = Array.from(machine.mixer_state());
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

// the mixer (src/frontend/src/sound.rs Mixer, as src/browser/speaker.js): after the reset (the first slice, before
// tests/devices/sb16.asm sets its own volumes) master and DAC at -14 dB
// (registers 0x30-0x33 = 24 << 3), the PC speaker at -18 dB (0x3B = 0), gains, treble and bass at 0 dB
const mixer_failures = [];
const near = (got, want) => got.length === want.length && got.every((v, i) => Math.abs(v - want[i]) < 1e-4);
const db = d => Math.pow(10, d / 20);
const mixer_reset = [db(-14), db(-14), db(-14), db(-14), db(-18), db(-18), 0, 0, 0, 0];
const after_reset = first_mixer;
if(!near(after_reset, mixer_reset)) mixer_failures.push(`mixer after reset ${after_reset}, expected ${mixer_reset}`);
// through the mixer's ports (0x224 the index, 0x225 the data): master left 0 dB, treble left +14 dB (0xF0 >> 3 = 30)
const write = (index, value) => { machine.core_call("sb16_port_write", [0x224, index]); machine.core_call("sb16_port_write", [0x225, value]); };
write(0x30, 0xF8);
write(0x44, 0xF0);
write(0x41, 0x80); // gain left +12 dB
machine.run_slice();
const now = Array.from(machine.mixer_state());
const mixer_set = [db(12), now[1], db(-14), db(-14), db(-18), db(-18), 14, 0, 0, 0];
const after_set = Array.from(machine.mixer_state());
if(!near(after_set, mixer_set)) mixer_failures.push(`mixer after writes ${after_set}, expected ${mixer_set}`);
// a state keeps the registers: restored, the same settings (sb16_mixer_full_update)
const state = machine.save_state();
write(0x30, 0xC0);
machine.run_slice();
machine.restore_state(state);
const after_restore = Array.from(machine.mixer_state());
if(!near(after_restore, mixer_set)) mixer_failures.push(`mixer after restore ${after_restore}, expected ${mixer_set}`);

const failures = [...mixer_failures];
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
