#!/usr/bin/env node
// The Rust front end boots the kernel and initrd of its 9p base filesystem (bzimage_initrd_from_filesystem; as
// src/browser/starter.js get_bzimage_initrd_from_filesystem, the archlinux-boot profile): /boot holds
// vmlinuz-linux (buildroot's kernel, zstd-compressed), an older vmlinuz-linux-fallback that must not be picked, and
// initramfs-linux.img, served with fs.json from a local HTTP server. The guest reaches its shell and sees its /mnt;
// cpuid_level: 2 (as the profile that sets it) is the guest's CPUID level.
// Needs build/frontend/v86_front.js and build/v86.wasm.
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import timers from "node:timers";
import url from "node:url";
import zlib from "node:zlib";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));

const sha = b => crypto.createHash("sha256").update(b).digest("hex");
const kernel = fs.readFileSync(ROOT + "images/buildroot-bzimage68.bin");
const fallback = Buffer.from("not a kernel");
// (an empty initrd: buildroot's own initramfs is in its kernel)
const initrd = Buffer.alloc(512);
const files = new Map([[sha(kernel) + ".bin.zst", zlib.zstdCompressSync(kernel)], [sha(fallback), fallback], [sha(initrd), initrd]]);
const t = 1700000000;
const basefs = { version: 3, size: kernel.length + fallback.length + initrd.length, fsroot: [
    ["boot", 0, t, 0o40755, 0, 0, [
        ["vmlinuz-linux-fallback", fallback.length, t, 0o100644, 0, 0, sha(fallback)],
        ["vmlinuz-linux", kernel.length, t, 0o100644, 0, 0, sha(kernel) + ".bin.zst"],
        ["initramfs-linux.img", initrd.length, t, 0o100644, 0, 0, sha(initrd)],
    ]],
] };
const server = http.createServer((req, res) =>
{
    const name = req.url.slice(1);
    if(name === "fs.json") { res.end(JSON.stringify(basefs)); return; }
    const file = files.get(name.replace(/^base\//, ""));
    if(!file) { res.statusCode = 404; res.end(); return; }
    res.end(file);
});
await new Promise(r => server.listen(0, "127.0.0.1", r));
const origin = "http://127.0.0.1:" + server.address().port;

const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });
const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
    memory_size: 128 << 20,
    bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
    cmdline: "console=ttyS0 tsc=reliable mitigations=off random.trust_cpu=on",
    disable_jit: process.env.JIT === "0",
    filesystem: { basefs: { url: origin + "/fs.json" }, baseurl: origin + "/base" },
    bzimage_initrd_from_filesystem: true,
    cpuid_level: 2,
});

let serial = "";
const t0 = Date.now();
let sent = false;
while(Date.now() - t0 < 120000)
{
    const wait = machine.run_slice();
    serial += new TextDecoder().decode(machine.take_serial());
    if(!sent && /~% $/.test(serial))
    {
        console.log("ok: booted the kernel from /boot/vmlinuz-linux of the 9p filesystem");
        sent = true;
        serial = "";
        machine.serial_send(new TextEncoder().encode("ls /mnt/boot | cat; grep -m1 'cpuid level' /proc/cpuinfo; echo k$((40+2))\n"));
    }
    else if(sent && /k42\r?\n~% $/.test(serial))
    {
        if(!/vmlinuz-linux-fallback/.test(serial)) break;
        console.log("ok: the guest sees /mnt/boot");
        if(!/cpuid level\s*:\s*2\r?$/m.test(serial)) break;
        console.log("ok: cpuid_level 2 is the guest's CPUID level");
        process.exit(0);
    }
    if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
    else await new Promise(r => timers.setImmediate(r));
}
console.log("FAIL\n" + serial.slice(-2000));
process.exit(1);
