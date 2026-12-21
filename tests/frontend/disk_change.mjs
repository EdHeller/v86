#!/usr/bin/env node
// The Rust front end's disks changed while the machine runs (src/frontend/src/ide.rs cdrom_set/cdrom_eject,
// floppy.rs insert_disk/eject_disk): MS-DOS from the hard disk, a CD put into the empty drive and taken out again
// (as tests/api/cdrom-insert-eject.js), then a floppy put in, written to, read back from the front end and ejected.
// Needs build/frontend/v86_front.js and build/v86.wasm.
import fs from "node:fs";
import timers from "node:timers";
import url from "node:url";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });

const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
    memory_size: 32 << 20,
    bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
    vga_bios: fs.readFileSync(ROOT + "bios/vgabios.bin"),
    disable_jit: process.env.JIT === "0",
    hda: fs.readFileSync(ROOT + "images/msdos622.img"),
});
const screen = () => machine.screen_text().join("\n");
const cls = () => machine.send_text("cls\n");

// [what the screen must show, what to do then]
const steps = [
    [/^C:\\>$/m, () => { cls(); }],
    [/^C:\\>$/m, () => machine.send_text("dir d:\n")],
    [/Abort, Retry, Fail\?/, async () => {
        machine.send_text("a");
        await machine.set_cdrom(fs.readFileSync(ROOT + "images/linux4.iso"));
        console.log("cdrom: inserted");
    }],
    [/^C:\\>$/m, () => { cls(); machine.send_text("dir d:\n"); }],
    [/BOOT\s+<DIR>/, () => {
        console.log("cdrom: listed");
        machine.eject_cdrom();
        cls();
        machine.send_text("dir d:\n");
    }],
    [/Abort, Retry, Fail\?|not ready/i, () => {
        console.log("cdrom: ejected");
        machine.send_text("a");
        if(machine.floppy_disk(0) !== undefined) throw new Error("floppy: a disk before one was put in");
        if(!machine.set_floppy(0, fs.readFileSync(ROOT + "images/freedos722.img"))) throw new Error("floppy: not accepted");
        console.log("floppy: inserted");
    }],
    [/^C:\\>$/m, () => { cls(); machine.send_text("echo v86fl>a:\\f.txt\n"); }],
    [/^C:\\>$/m, () => { cls(); machine.send_text("type a:\\f.txt\n"); }],
    [/^v86fl$/m, () => {
        const disk = machine.floppy_disk(0);
        if(!disk || !Buffer.from(disk).includes("v86fl")) throw new Error("floppy: the written file is not in the image");
        console.log("floppy: written, " + disk.length + " bytes");
        machine.eject_floppy(0);
        if(machine.floppy_disk(0) !== undefined) throw new Error("floppy: still there after the eject");
        cls();
        machine.send_text("dir a:\n");
    }],
    [/Abort, Retry, Fail\?|not ready/i, () => { console.log("floppy: ejected"); machine.send_text("a"); }],
    [/^C:\\>$/m, null],
];

const t0 = Date.now();
let step = 0, next_look = 0, busy = false;
while(Date.now() - t0 < 120000)
{
    const wait = machine.run_slice();
    if(!busy && Date.now() >= next_look)
    {
        next_look = Date.now() + 100;
        const [want, then] = steps[step];
        if(want.test(screen()))
        {
            if(!then) { console.log("disk change: ok"); machine.free(); process.exit(0); }
            busy = true;
            await then();
            busy = false;
            step++;
            next_look = Date.now() + 300;
        }
    }
    if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
    else await new Promise(r => timers.setImmediate(r));
}
console.log("disk change: FAIL at step " + step + "\n" + screen());
process.exit(1);
