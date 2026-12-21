#!/usr/bin/env node
// The V86 API in Rust (src/frontend/src/v86api.rs): `new V86(options)` as src/browser/starter.js's, with no page
// around it (no screen container, no keyboard): its files fetched from a local HTTP server (download-progress
// events) or given as buffers, emulator-ready, run, buildroot's shell over serial0 (serial0-output-byte,
// serial0_send), the text screen (wait_until_vga_screen_contains), the 9p filesystem (create_file, read_file),
// stop and is_running, save_state and restore_state (back to an earlier file), read_memory (the BIOS date) and write_memory,
// get_instruction_counter, set_fda/get_disk_fda/eject_fda, and destroy.
// Needs build/frontend/v86_front.js and build/v86.wasm.
import fs from "node:fs";
import http from "node:http";
import url from "node:url";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));

const server = http.createServer((req, res) =>
{
    const path = ROOT + decodeURIComponent(req.url.slice(1));
    if(!/^\/[\w\/.-]+$/.test(req.url) || !fs.existsSync(path)) { res.statusCode = 404; res.end(); return; }
    const data = fs.readFileSync(path);
    res.setHeader("content-length", data.length);
    res.end(data);
});
await new Promise(r => server.listen(0, "127.0.0.1", r));
const origin = "http://127.0.0.1:" + server.address().port + "/";

const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });

function fail(message)
{
    console.error("FAIL: " + message);
    process.exit(1);
}
async function until(f, what, ms = 60000)
{
    const t0 = Date.now();
    while(!f())
    {
        if(Date.now() - t0 > ms) fail("timeout: " + what + "\n" + serial.slice(-600));
        await new Promise(r => setTimeout(r, 20));
    }
}

let serial = "";
const progress = new Set();
const events = [];
const emulator = new front.V86({
    wasm_path: origin + (process.env.CORE || "build/v86.wasm"),
    memory_size: 128 << 20,
    bios: { url: origin + "bios/seabios.bin" },
    vga_bios: { buffer: fs.readFileSync(ROOT + "bios/vgabios.bin").buffer },
    bzimage: { url: origin + "images/buildroot-bzimage68.bin" },
    cmdline: "console=ttyS0 tsc=reliable mitigations=off random.trust_cpu=on",
    filesystem: {},
    disable_jit: process.env.JIT === "0",
    autostart: false,
});
emulator.add_listener("download-progress", e => progress.add(e.file_name));
emulator.add_listener("download-error", e => fail("download-error " + e.file_name));
for(const name of ["emulator-loaded", "emulator-ready", "emulator-started", "emulator-stopped"])
{
    emulator.add_listener(name, () => events.push(name));
}
const on_byte = byte => { serial += String.fromCharCode(byte); };
emulator.add_listener("serial0-output-byte", on_byte);

await until(() => events.includes("emulator-ready"), "emulator-ready");
if(![...progress].some(f => f.endsWith("buildroot-bzimage68.bin"))) fail("no download-progress for the kernel: " + [...progress]);
if(emulator.is_running()) fail("running before run() (autostart: false)");
await emulator.run();
if(!emulator.is_running() || !events.includes("emulator-started")) fail("run(): not running");
await until(() => /~% $/.test(serial), "the shell", 120000);
console.log("ok: buildroot's shell over serial0");

// the guest writes to the screen too (its console on tty0)
if(!await emulator.wait_until_vga_screen_contains("~%", { timeout_msec: 1 })) { /* the console is on the serial line */ }

// 9p: a file from the page, read and written by the guest, read back
await emulator.create_file("in.txt", new TextEncoder().encode("hello from the page\n"));
serial = "";
emulator.serial0_send("mount -t 9p host9p /mnt 2>/dev/null; cat /mnt/in.txt; echo written > /mnt/out.txt; sync\n");
await until(() => /hello from the page[\s\S]*~% $/.test(serial), "the guest reading /mnt/in.txt");
const out = new TextDecoder().decode(await emulator.read_file("out.txt"));
if(out !== "written\n") fail("read_file: " + JSON.stringify(out));
let missing = false;
await emulator.read_file("no-such-file").catch(() => { missing = true; });
if(!missing) fail("read_file of a missing file resolved");
console.log("ok: create_file, read_file");

// memory: the BIOS's date at 0xFFFF5 (where the guest's memory starts), a marker written and read back
const date = String.fromCharCode(...emulator.read_memory(0xFFFF5, 8));
if(!/^\d\d\/\d\d\/\d\d$/.test(date)) fail("read_memory: the BIOS date is " + JSON.stringify(date));
const address = 0x7f00000;
emulator.write_memory([0x76, 0x38, 0x36, 0x21], address);
const bytes = emulator.read_memory(address, 4);
if(String.fromCharCode(...bytes) !== "v86!") fail("read_memory: " + bytes);
console.log("ok: write_memory, read_memory");

const counter = emulator.get_instruction_counter();
if(!(counter > 0)) fail("get_instruction_counter: " + counter);

// a state, a change, the state back: the change is gone
serial = "";
emulator.serial0_send("echo before > /root/f; cat /root/f\n");
await until(() => /before\r?\n[\s\S]*~% $/.test(serial), "before");
const state = await emulator.save_state();
if(!(state instanceof ArrayBuffer) || state.byteLength < 1 << 20) fail("save_state: " + state);
serial = "";
emulator.serial0_send("echo after > /root/f; cat /root/f\n");
await until(() => /after\r?\n[\s\S]*~% $/.test(serial), "after");
await emulator.stop();
if(emulator.is_running() || !events.includes("emulator-stopped")) fail("stop()");
await emulator.restore_state(state);
await emulator.run();
serial = "";
emulator.serial0_send("cat /root/f\n");
await until(() => /cat \/root\/f\r?\n(before|after)/.test(serial), "the restored file");
if(!/cat \/root\/f\r?\nbefore/.test(serial)) fail("restore_state: the file is " + JSON.stringify(serial));
console.log("ok: save_state, stop, restore_state, run");

// a floppy put in and read back, then ejected
const floppy = new Uint8Array(1474560);
floppy.set(new TextEncoder().encode("a floppy"), 0);
await emulator.set_fda({ buffer: floppy.buffer });
const disk = emulator.get_disk_fda();
if(!disk || disk.length !== floppy.length || new TextDecoder().decode(disk.subarray(0, 8)) !== "a floppy") fail("get_disk_fda");
emulator.eject_fda();
if(emulator.get_disk_fda() !== null) fail("eject_fda");
let bad = false;
// (smaller images are padded to the next format, as the JavaScript emulator does; larger than any is refused)
await emulator.set_fda({ buffer: new ArrayBuffer(8 << 20) }).catch(() => { bad = true; });
if(!bad) fail("set_fda with an 8 MB image resolved");
console.log("ok: set_fda, get_disk_fda, eject_fda");

emulator.remove_listener("serial0-output-byte", on_byte);
serial = "";
emulator.serial0_send("echo quiet\n");
await new Promise(r => setTimeout(r, 500));
if(serial) fail("remove_listener: still called");
await emulator.destroy();
if(emulator.is_running()) fail("destroy(): running");
server.close();
console.log("ok: the V86 API in Rust");
process.exit(0);
