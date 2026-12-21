#!/usr/bin/env node
// The Rust front end's virtio-snd (src/frontend/src/virtio.rs, the core's model): Alpine's virtio_snd driver finds
// the card, tests/frontend/pcm_play.c (built here with clang for i386, without a C library; sent through 9p) plays
// 0.2 s of a known pattern at 48000 Hz, S16 stereo, and the samples the page would take (dac_take) are exactly that
// pattern, at that rate (sound_state). As tests/usb.mjs: needs Alpine's x86 kernel, initramfs (/root/jitwork/kern,
// KERN=dir) and its ISO beside that directory, clang, build/frontend/v86_front.js and build/v86.wasm.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import timers from "node:timers";
import url from "node:url";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const KERN = process.env.KERN || "/root/jitwork/kern";
if(!fs.existsSync(KERN + "/vmlinuz-x86"))
{
    console.log("skipped: no " + KERN + "/vmlinuz-x86");
    process.exit(0);
}
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "pcm-"));
execFileSync("clang", ["--target=i386-linux-gnu", "-ffreestanding", "-fno-stack-protector", "-nostdlib", "-static", "-O2",
    "-o", path.join(dir, "pcm_play"), ROOT + "tests/frontend/pcm_play.c"]);
const player = fs.readFileSync(path.join(dir, "pcm_play"));
fs.rmSync(dir, { recursive: true });

const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });
const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
    memory_size: 256 << 20,
    bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
    bzimage: fs.readFileSync(KERN + "/vmlinuz-x86"),
    initrd: fs.readFileSync(KERN + "/initramfs-x86"),
    cdrom: fs.readFileSync(KERN + "/../alpine-virt-3.24.3-x86.iso"),
    cmdline: "modules=loop,squashfs,sd-mod console=ttyS0,115200 tsc=reliable mitigations=off random.trust_cpu=on",
    virtio_snd: true,
    filesystem: true,
});
const FRAMES = 9600;
const send = text => machine.serial_send(new TextEncoder().encode(text));

let serial = "", stage = 0, rate = 0;
const left = [], right = [];
const t0 = Date.now();
while(Date.now() - t0 < 300000)
{
    const wait = machine.run_slice();
    serial += new TextDecoder().decode(machine.take_serial());
    const s = machine.dac_take();
    const n = s.length / 2;
    for(let i = 0; i < n; i++) { left.push(s[i]); right.push(s[n + i]); }
    if(machine.sound_state()[1]) rate = machine.sound_state()[2];
    if(stage === 0 && /localhost login: $/.test(serial))
    {
        stage = 1;
        serial = "";
        send("root\n");
    }
    else if(stage === 1 && /:~# (\x1b\[6n)?$/.test(serial))
    {
        stage = 2;
        serial = "";
        machine.create_file("/pcm_play", player);
        send("modprobe virtio_snd; modprobe 9pnet_virtio; modprobe 9p; mount -t 9p -o trans=virtio host9p /mnt && " +
            "cp /mnt/pcm_play /tmp/ && chmod +x /tmp/pcm_play; sleep 1; cat /proc/asound/cards; /tmp/pcm_play; echo status=$?\n");
    }
    else if(stage === 2 && /status=\d+/.test(serial))
    {
        const status = +serial.match(/status=(\d+)/)[1];
        if(!/virtio-snd/.test(serial) || status !== 0) { console.log("FAIL: the player's status " + status); break; }
        console.log("ok: Alpine's virtio-snd card played (pcm_play exited 0)");
        stage = 3;
        // (the last periods still to take)
        setTimeout(() => { stage = 4; }, 1000);
    }
    else if(stage === 4)
    {
        const start = left.findIndex(v => v === Math.fround(-14400 / 32768));
        let bad = start < 0 || left.length - start < FRAMES ? "only " + left.length + " samples" : "";
        for(let i = 0; !bad && i < FRAMES; i++)
        {
            const want = Math.fround((i * 3 - 14400) / 32768);
            if(left[start + i] !== want || right[start + i] !== Math.fround(-(i * 3 - 14400) / 32768))
            {
                bad = `sample ${i}: ${left[start + i]}, ${right[start + i]}, expected ${want}`;
            }
        }
        if(bad || rate !== 48000) { console.log("FAIL: " + (bad || "rate " + rate)); break; }
        console.log(`ok: the page took the ${FRAMES} frames played, exactly, at ${rate} Hz`);
        process.exit(0);
    }
    if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
    else await new Promise(r => timers.setImmediate(r));
}
console.log(`FAIL at stage ${stage}\n` + serial.slice(-1500));
process.exit(1);
