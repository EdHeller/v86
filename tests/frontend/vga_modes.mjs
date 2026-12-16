#!/usr/bin/env node
// The Rust front end's graphical modes: tests/devices/vga_modes.asm (modes 13h, 04h, 12h, 0Dh, 06h, VBE 0x101, then
// 12h panned with a split screen; a letter A..G on COM1 at each) booted from a floppy, each mode drawn by the front
// end (render_frame) and compared pixel by pixel with tools/profile/vga_reference.mjs, the drawing as src/vga.js had
// it in JavaScript. Needs nasm, build/frontend/v86_front.js and build/v86.wasm.
import fs from "node:fs";
import timers from "node:timers";
import os from "node:os";
import path from "node:path";
import url from "node:url";
import { execFileSync } from "node:child_process";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const { reference_draw } = await import(ROOT + "tools/profile/vga_reference.mjs");
const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });

const dir = fs.mkdtempSync(path.join(os.tmpdir(), "v86-vga-modes-"));
execFileSync("nasm", ["-f", "bin", "-o", path.join(dir, "boot.bin"), path.join(ROOT, "tests/devices/vga_modes.asm")]);
const floppy = new Uint8Array(1474560);
floppy.set(fs.readFileSync(path.join(dir, "boot.bin")));
fs.rmSync(dir, { recursive: true });

const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
    memory_size: 32 << 20,
    bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
    vga_bios: fs.readFileSync(ROOT + "bios/vgabios.bin"),
    fda: floppy,
    disable_jit: process.env.JIT === "0",
});
const call = (name, ...args) => machine.core_call(name, args);
const i32 = (at, n) => new Int32Array(machine.core_memory().buffer, at >>> 0, n);

/** The VGA's state as reference_draw reads it, from the core (struct VgaRegs, VgaLegacy: src/vga.js's fields) */
function core_vga()
{
    const buffer = machine.core_memory().buffer;
    const regs = i32(call("get_vga_regs_addr"), 32), legacy_at = call("get_vga_legacy_addr") >>> 0;
    const planes = legacy_at + 72 + 4096;
    const [virtual_width, virtual_height] = machine.screen_virtual_size();
    return {
        attribute_mode: regs[2], color_plane_enable: regs[3], color_select: regs[5], start_address: regs[27],
        underline_location_register: regs[29], crtc_mode: regs[30], planar_mode: i32(legacy_at, 8)[2],
        plane0: new Uint8Array(buffer, planes, 0x10000), plane1: new Uint8Array(buffer, planes + 0x10000, 0x10000),
        plane2: new Uint8Array(buffer, planes + 0x20000, 0x10000), plane3: new Uint8Array(buffer, planes + 0x30000, 0x10000),
        vga256_palette: i32(call("vga_palette_addr"), 256), dac_map: new Uint8Array(buffer, call("vga_dac_map_addr") >>> 0, 16),
        virtual_width, virtual_height,
    };
}

function check(mark)
{
    const svga = i32(call("get_vga_legacy_addr"), 1)[0] !== 0;
    machine.screen_refresh();
    if(svga)
    {
        // (a pattern in the frame buffer first: the BIOS cleared it)
        const at = machine.svga_memory_addr();
        const memory = new Uint8Array(machine.core_memory().buffer, at, 1 << 20);
        for(let i = 0; i < 1 << 20; i++) memory[i] = i * 7 + (i >> 9) & 0xFF;
    }
    const frame = new Int32Array(new Uint8Array(machine.render_frame()).buffer);
    const [width, height] = machine.screen_size();
    let differ = 0, count;
    if(svga)
    {
        const memory = new Uint8Array(machine.core_memory().buffer, machine.svga_memory_addr(), 1 << 20);
        const palette = i32(call("vga_palette_addr"), 256);
        count = width * height;
        for(let i = 0; i < count; i++)
        {
            const color = palette[memory[i]];
            if(frame[i] !== (color & 0xFF00 | color << 16 | color >> 16 | 0xFF000000)) differ++;
        }
    }
    else
    {
        const drawn = new Int32Array(new Uint8Array(machine.screen_buffer()).buffer);
        const expected = reference_draw(core_vga());
        count = Math.min(expected.length, drawn.length, 8 * 64 * 1024);
        for(let i = 0; i < count; i++) if((drawn[i] | 0xFF000000) !== (expected[i] | 0xFF000000)) differ++;
        // and the screen: the layers (vga_update_layers) of the reference's buffer, as the page's putImageData
        // places them (src/browser/screen.js update_buffer), against what render_frame composed
        const count_layers = call("vga_update_layers");
        const layers = count_layers > 0 ? i32(call("vga_layers_addr"), 5 * count_layers) : [];
        const screen = new Int32Array(width * height);
        const [vw, vh] = machine.screen_virtual_size();
        for(let l = 0; l < layers.length; l += 5)
        {
            const [screen_x, screen_y, buffer_y, buffer_width, buffer_height] = layers.slice(l, l + 5);
            for(let y = buffer_y; y < buffer_y + buffer_height && y < vh; y++)
            {
                for(let x = 0; x < buffer_width && x < vw; x++)
                {
                    const sx = screen_x + x, sy = screen_y + y - buffer_y;
                    if(sx >= 0 && sx < width && sy >= 0 && sy < height) screen[sy * width + sx] = expected[y * vw + x];
                }
            }
        }
        let screen_differ = 0;
        for(let i = 0; i < width * height; i++) if((frame[i] | 0xFF000000) !== (screen[i] | 0xFF000000)) screen_differ++;
        if(screen_differ) console.log(mark + ": " + screen_differ + " pixels of the screen differ (" + layers.length / 5 + " layers)");
        differ += screen_differ;
    }
    console.log(mark + ": " + (svga ? "svga " : "") + width + "x" + height + ", " + count + " pixels, " + differ + " differ");
    return differ === 0 && machine.screen_graphical();
}

const t0 = Date.now();
let serial = "", seen = "", ok = true;
while(Date.now() - t0 < 120000 && seen.length < 7)
{
    const wait = machine.run_slice();
    serial += new TextDecoder().decode(machine.take_serial());
    for(const mark of "ABCDEFG")
    {
        if(serial.includes(mark) && !seen.includes(mark))
        {
            seen += mark;
            ok = check(mark) && ok;
        }
    }
    if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
    else await new Promise(r => timers.setImmediate(r));
}
if(seen.length < 7) { console.log("FAIL: marks seen: " + JSON.stringify(seen) + ", serial " + JSON.stringify(serial.slice(-200))); process.exit(1); }
console.log(ok ? "ok: every mode drawn as the reference" : "FAIL: pixels differ");
process.exit(ok ? 0 : 1);
