#!/usr/bin/env node
// The site's Arch Linux profile in the Rust front end (src/browser/main.js "archlinux": 512 MB, 8 MB VGA memory,
// virtio-net, the 9p root at baseurl, the JavaScript emulator's saved state arch_state-v3.bin.zst): the state is
// restored (src/frontend/src/js_state.rs, restore_9p), keys typed into the guest's shell run commands that read the 9p
// root (files fetched from baseurl as they are read) and write their output to /dev/ttyS0.
// Needs images/arch-dl/arch_state-v3.bin.zst (from https://i.copy.sh/) and network access to the baseurl
// (ARCH_BASEURL, default https://i.copy.sh/arch/). Skipped (exit 0) without the state file.
import fs from "node:fs";
import timers from "node:timers";
import url from "node:url";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const STATE = ROOT + "images/arch-dl/arch_state-v3.bin.zst";
if(!fs.existsSync(STATE)) { console.log("skipped: no " + STATE); process.exit(0); }

const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });
const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
    memory_size: 512 << 20,
    vga_memory_size: 8 << 20,
    bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
    vga_bios: fs.readFileSync(ROOT + "bios/vgabios.bin"),
    disable_jit: process.env.JIT === "0",
    filesystem: { baseurl: process.env.ARCH_BASEURL || "https://i.copy.sh/arch/" },
    net: true,
    net_device: "virtio",
});
machine.restore_js_state(fs.readFileSync(STATE));
console.log("ok: the Arch Linux state restored");

let serial = "";
async function until(re, what, ms = 120000)
{
    const t0 = Date.now();
    while(!re.test(serial))
    {
        if(Date.now() - t0 > ms) { console.log("FAIL: " + what + "\nserial: " + JSON.stringify(serial.slice(-1500))); process.exit(1); }
        const wait = machine.run_slice();
        serial += new TextDecoder().decode(machine.take_serial());
        if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
        else await new Promise(r => timers.setImmediate(r));
    }
}
machine.send_text("(cat /etc/os-release; ls /usr/bin | wc -l; echo arch$((40+2))) > /dev/ttyS0\n");
await until(/arch42/, "no answer on the serial port");
if(!/Arch Linux/.test(serial)) { console.log("FAIL: /etc/os-release\n" + serial); process.exit(1); }
console.log("ok: the guest read its 9p root: " + JSON.stringify(serial.match(/PRETTY_NAME=.*/)?.[0]) + ", " + serial.match(/\n\s*(\d+)\s*\r?\n/)?.[1] + " files in /usr/bin");
machine.send_text("echo written > /root/rust.txt; cat /root/rust.txt > /dev/ttyS0; echo w$?  > /dev/ttyS0\n");
await until(/w0/, "no answer to the write");
if(!/written/.test(serial)) { console.log("FAIL: /root/rust.txt\n" + serial); process.exit(1); }
console.log("ok: a file written and read back in the 9p root");
console.log("ok: the Arch Linux profile's state runs in the Rust front end");
process.exit(0);
