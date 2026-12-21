#!/usr/bin/env node
// A state saved by the JavaScript emulator restored into the Rust front end (src/frontend/src/js_state.rs): the
// JavaScript emulator (src/main.js) boots images/linux4.iso to its shell, types a command and saves its state; a Rust
// front end machine with the same CD and memory takes it (uncompressed, and zstd-compressed as the site's states are),
// shows the same screen and answers a new command.
// Needs build/frontend/v86_front.js and build/v86.wasm.
import fs from "node:fs";
import timers from "node:timers";
import url from "node:url";
import zlib from "node:zlib";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));

const { V86 } = await import(ROOT + "src/main.js");
const js = new V86({ bios: { url: ROOT + "bios/seabios.bin" }, vga_bios: { url: ROOT + "bios/vgabios.bin" },
    cdrom: { url: ROOT + "images/linux4.iso", async: false }, autostart: true, memory_size: 64 << 20, log_level: 0,
    wasm_path: ROOT + (process.env.CORE || "build/v86.wasm") });
await new Promise(r => js.add_listener("emulator-ready", r));
await js.wait_until_vga_screen_contains("~% ");
js.keyboard_send_text("echo before$((1+1))\n");
await js.wait_until_vga_screen_contains("before2");
await new Promise(r => setTimeout(r, 500));
await js.stop();
const state = new Uint8Array(await js.save_state());
const js_screen = js.screen_adapter.get_text_screen().map(l => l.trimEnd());
js.destroy();
console.log("the JavaScript emulator's state: " + (state.length / 1e6).toFixed(1) + " MB");

const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });

async function run(name, bytes)
{
    const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
        memory_size: 64 << 20,
        bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
        vga_bios: fs.readFileSync(ROOT + "bios/vgabios.bin"),
        disable_jit: process.env.JIT === "0",
        cdrom: fs.readFileSync(ROOT + "images/linux4.iso"),
    });
    machine.restore_js_state(bytes);
    machine.run_slice();
    const screen = () => machine.screen_text().map(l => l.trimEnd());
    const first = screen();
    const same = first.join("\n").includes("before2") && first.filter((l, i) => l === js_screen[i]).length >= js_screen.length - 2;
    if(!same) { console.log(name + ": FAIL: the screen after the restore\n" + first.join("\n")); machine.free(); return false; }
    machine.send_text("echo after$((40+2))\n");
    const t0 = Date.now();
    while(Date.now() - t0 < 60000)
    {
        const wait = machine.run_slice();
        if(/^after42$/m.test(screen().join("\n")))
        {
            console.log(name + ": ok: the same screen, and the shell answers (" + ((Date.now() - t0) / 1000).toFixed(1) + " s)");
            machine.free();
            return true;
        }
        if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
        else await new Promise(r => timers.setImmediate(r));
    }
    console.log(name + ": FAIL: no answer\n" + screen().join("\n"));
    machine.free();
    return false;
}

const ok = await run("uncompressed", state) & await run("zstd", zlib.zstdCompressSync(state));
if(!ok) process.exit(1);
console.log("ok: the JavaScript emulator's state restored into the Rust front end");
process.exit(0);
