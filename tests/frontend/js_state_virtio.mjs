#!/usr/bin/env node
// A state saved by the JavaScript emulator, with virtio devices, restored into the Rust front end
// (src/frontend/src/js_state.rs, restore_virtio): the JavaScript emulator (src/main.js) boots buildroot with
// virtio-console, virtio-balloon and virtio-blk, writes to /dev/hvc0 and /dev/vda, fills the balloon with 5000 pages
// and saves. A Rust front end machine with the same devices takes the state; the guest's shell answers on the serial
// port, writes to /dev/hvc0 again, reads back what it wrote to /dev/vda (the image came with the state), and the
// balloon, still holding 5000 pages, is emptied by the driver.
// Needs build/frontend/v86_front.js and build/v86.wasm.
import fs from "node:fs";
import timers from "node:timers";
import url from "node:url";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const CMDLINE = "console=ttyS0 tsc=reliable mitigations=off random.trust_cpu=on";
const blk = () => { const image = new Uint8Array(1 << 20); image.set(new TextEncoder().encode("v86vblk!")); return image; };

const { V86 } = await import(ROOT + "src/main.js");
const js = new V86({ bios: { url: ROOT + "bios/seabios.bin" }, bzimage: { url: ROOT + "images/buildroot-bzimage68.bin" },
    cmdline: CMDLINE, autostart: true, memory_size: 128 << 20, log_level: 0,
    virtio_console: true, virtio_balloon: true, virtio_blk: { buffer: blk().buffer },
    wasm_path: ROOT + (process.env.CORE || "build/v86.wasm") });
let js_serial = "";
js.add_listener("serial0-output-byte", b => { js_serial += String.fromCharCode(b); });
const js_until = async (re, what) =>
{
    const t = Date.now();
    while(!re.test(js_serial))
    {
        if(Date.now() - t > 120000) { console.log("FAIL (JavaScript emulator): " + what + "\n" + js_serial.slice(-1500)); process.exit(1); }
        await new Promise(r => setTimeout(r, 20));
    }
};
await new Promise(r => js.add_listener("emulator-ready", r));
await js_until(/~% $/, "no shell");
js_serial = "";
js.serial0_send("ls /sys/bus/virtio/devices/ | wc -l; echo first > /dev/hvc0; echo -n jsWrote | dd of=/dev/vda bs=512 seek=2 conv=notrunc,fsync 2>/dev/null; echo w$?\n");
await js_until(/w0\r?\n~% $/, "the virtio commands");
if(!/^3\r?$/m.test(js_serial)) { console.log("FAIL: the JavaScript emulator's guest has no 3 virtio devices\n" + js_serial); process.exit(1); }
const balloon = js.v86.cpu.devices.virtio_balloon;
balloon.Inflate(5000);
{
    const t = Date.now();
    while(balloon.actual !== 5000)
    {
        if(Date.now() - t > 60000) { console.log("FAIL: the JavaScript emulator's balloon: " + balloon.actual); process.exit(1); }
        await new Promise(r => setTimeout(r, 20));
    }
}
await new Promise(r => setTimeout(r, 300));
await js.stop();
const state = new Uint8Array(await js.save_state());
js.destroy();
console.log("the JavaScript emulator's state: " + (state.length / 1e6).toFixed(1) + " MB (virtio-console, -balloon at 5000 pages, -blk)");

const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });
const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
    memory_size: 128 << 20,
    bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
    bzimage: fs.readFileSync(ROOT + "images/buildroot-bzimage68.bin"),
    cmdline: CMDLINE,
    disable_jit: process.env.JIT === "0",
    virtio_console: true,
    virtio_balloon: true,
    virtio_blk: blk(),
});
machine.restore_js_state(state);

let serial = "", hvc = "";
async function until(done, what)
{
    const t = Date.now();
    while(!done())
    {
        if(Date.now() - t > 60000) { console.log("FAIL: " + what + "\n" + serial.slice(-1500) + "\nhvc: " + JSON.stringify(hvc)); process.exit(1); }
        const wait = machine.run_slice();
        serial += new TextDecoder().decode(machine.take_serial());
        hvc += new TextDecoder().decode(machine.take_console(0));
        if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
        else await new Promise(r => timers.setImmediate(r));
    }
}
const image = machine.virtio_blk_image();
if(new TextDecoder().decode(image.subarray(1024, 1031)) !== "jsWrote") { console.log("FAIL: the virtio-blk image did not come with the state"); process.exit(1); }
console.log("ok: the virtio-blk image came with the state");
if(machine.balloon_pages().join() !== "5000,5000") { console.log("FAIL: the balloon after the restore: " + machine.balloon_pages()); process.exit(1); }
console.log("ok: the balloon after the restore: 5000 pages asked, 5000 held");

machine.serial_send(new TextEncoder().encode("echo second > /dev/hvc0; dd if=/dev/vda bs=512 skip=2 count=1 2>/dev/null | head -c 7; echo; echo r$((40+2))\n"));
await until(() => /r42\r?\n~% $/.test(serial), "no answer from the shell");
console.log("ok: the shell answers on the serial port");
if(!/^jsWrote\r?$/m.test(serial)) { console.log("FAIL: /dev/vda read back\n" + serial); process.exit(1); }
console.log("ok: /dev/vda reads what the guest wrote before the save");
await until(() => /second/.test(hvc), "nothing on /dev/hvc0");
console.log("ok: the guest wrote to /dev/hvc0: " + JSON.stringify(hvc));
machine.balloon_deflate(5000);
await until(() => machine.balloon_pages()[1] === 0, "the driver taking the balloon's pages back (" + machine.balloon_pages() + ")");
console.log("ok: the balloon emptied by the driver");
console.log("ok: the JavaScript emulator's virtio state restored into the Rust front end");
process.exit(0);
