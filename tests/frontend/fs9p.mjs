#!/usr/bin/env node
// The Rust front end's 9p filesystem (src/frontend/src/fs9p.rs, the core's 9p and inode table): a file the page put
// in (create_file) is read in the guest's /mnt; files the guest writes, moves into a new directory, lists and
// deletes; a 300 KB random file has the same md5 in the guest and as the page reads it (read_file).
// Needs build/frontend/v86_front.js and build/v86.wasm.
import crypto from "node:crypto";
import fs from "node:fs";
import timers from "node:timers";
import url from "node:url";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });
const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
    memory_size: 128 << 20,
    bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
    bzimage: fs.readFileSync(ROOT + "images/buildroot-bzimage68.bin"),
    cmdline: "console=ttyS0 tsc=reliable mitigations=off random.trust_cpu=on",
    disable_jit: process.env.JIT === "0",
    filesystem: true,
});
if(!machine.create_file("/hello.txt", new TextEncoder().encode("hi from the page\n"))) throw new Error("create_file");

const text = bytes => new TextDecoder().decode(bytes);
const steps = [
    ["cat /mnt/hello.txt\n", /hi from the page/],
    ["echo from guest > /mnt/out.txt; mkdir /mnt/d; mv /mnt/out.txt /mnt/d/moved.txt; ls /mnt; ls /mnt/d\n", /moved\.txt/,
        () => text(machine.read_file("/d/moved.txt")) === "from guest\n" && !machine.read_file("/out.txt")],
    ["dd if=/dev/urandom of=/mnt/big bs=1k count=300 2>/dev/null; md5sum /mnt/big\n", /([0-9a-f]{32}) {2}\/mnt\/big/,
        serial => serial.match(/([0-9a-f]{32}) {2}\/mnt\/big/)[1] === crypto.createHash("md5").update(machine.read_file("/big")).digest("hex")],
    ["rm /mnt/hello.txt; ls -la /mnt | grep -c hello; echo removed\n", /0\r?\nremoved/, () => !machine.read_file("/hello.txt")],
];
let serial = "", step = -1;
const t0 = Date.now();
while(Date.now() - t0 < 180000)
{
    const wait = machine.run_slice();
    serial += text(machine.take_serial());
    if(step === -1 ? /~% $/.test(serial) : steps[step][1].test(serial) && /~% $/.test(serial))
    {
        if(step >= 0)
        {
            if(steps[step][2] && !steps[step][2](serial)) break;
            console.log("ok: " + steps[step][0].trim());
        }
        if(++step === steps.length) process.exit(0);
        serial = "";
        machine.serial_send(new TextEncoder().encode(steps[step][0]));
    }
    if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
    else await new Promise(r => timers.setImmediate(r));
}
console.log("FAIL at " + JSON.stringify(steps[Math.max(step, 0)][0]) + "\n" + serial.slice(-1500));
process.exit(1);
