#!/usr/bin/env node
// The Rust front end's virtio-input (src/frontend/src/virtio.rs: QEMU's configuration, the core's model): Alpine's
// virtio_input driver finds "QEMU Virtio Keyboard" (KIND=keyboard) or "QEMU Virtio Tablet" (the default), and the
// guest reads its events from /dev/input: a key (send_scancodes), or the tablet's position, a click and the wheel
// (mouse_absolute, mouse_buttons, mouse_wheel). As tests/usb.mjs VINP=...: needs Alpine's x86 kernel and initramfs
// in /root/jitwork/kern (KERN=dir), its ISO beside that directory, build/frontend/v86_front.js and build/v86.wasm.
import fs from "node:fs";
import timers from "node:timers";
import url from "node:url";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const KERN = process.env.KERN || "/root/jitwork/kern";
const KIND = process.env.KIND || "tablet";
if(!fs.existsSync(KERN + "/vmlinuz-x86"))
{
    console.log("skipped: no " + KERN + "/vmlinuz-x86");
    process.exit(0);
}
const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });
const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
    memory_size: 256 << 20,
    bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
    bzimage: fs.readFileSync(KERN + "/vmlinuz-x86"),
    initrd: fs.readFileSync(KERN + "/initramfs-x86"),
    cdrom: fs.readFileSync(KERN + "/../alpine-virt-3.24.3-x86.iso"),
    cmdline: "modules=loop,squashfs,sd-mod console=ttyS0,115200 tsc=reliable mitigations=off random.trust_cpu=on",
    virtio_input: KIND,
});
const NAME = KIND === "keyboard" ? "QEMU Virtio Keyboard" : "QEMU Virtio Tablet";
// (struct input_event on i386: the time, then type, code and value)
const event = (type, code, value) => [type, 0, code & 0xFF, code >> 8, value & 0xFF, value >> 8 & 0xFF, value >> 16 & 0xFF, value >>> 24]
    .map(b => b.toString(16).padStart(2, "0")).join("");
const WANTED = KIND === "keyboard" ? [event(1, 30, 1), event(1, 30, 0)] :
    [event(3, 0, 0x4000), event(3, 1, 0x2000), event(1, 0x110, 1), event(1, 0x110, 0), event(2, 8, 1)];
const send = text => machine.serial_send(new TextEncoder().encode(text));

let serial = "", stage = 0, at = 0;
const t0 = Date.now();
while(Date.now() - t0 < 240000)
{
    const wait = machine.run_slice();
    serial += new TextDecoder().decode(machine.take_serial());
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
        send("modprobe virtio_input; modprobe evdev; sleep 1; for e in /sys/class/input/event*; do " +
            `grep -q "${NAME}" $e/device/name && E=/dev/input/\${e##*/}; done; echo dev=$E; cat $E > /tmp/ev & sleep 1; echo ready\n`);
    }
    else if(stage === 2 && /\nready\r?\n/.test(serial))
    {
        if(!/dev=\/dev\/input\/event\d/.test(serial)) break;
        console.log("ok: the guest's input device: " + NAME + " (" + serial.match(/dev=(\/dev\/input\/event\d+)/)[1] + ")");
        if(KIND === "keyboard")
        {
            machine.send_scancodes(new Uint8Array([0x1E, 0x9E]));
        }
        else
        {
            if(!machine.mouse_absolute(400, 150, 800, 600)) break;
            machine.mouse_buttons(true, false, false);
            machine.mouse_buttons(false, false, false);
            machine.mouse_wheel(1, 0);
        }
        stage = 3;
        at = Date.now();
    }
    else if(stage === 3 && Date.now() - at > 1000)
    {
        stage = 4;
        serial = "";
        send("kill %1; od -An -tx1 -v /tmp/ev | tr -d ' \\n'; echo; echo done\n");
    }
    else if(stage === 4 && /\ndone\r?\n/.test(serial))
    {
        const missing = WANTED.filter(e => !serial.includes(e));
        if(missing.length)
        {
            console.log("events not read: " + missing.join(" "));
            break;
        }
        console.log("ok: the guest read the events (" + WANTED.length + " of them, and the SYN_REPORTs)");
        process.exit(0);
    }
    if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
    else await new Promise(r => timers.setImmediate(r));
}
console.log(`FAIL at stage ${stage}\n` + serial.slice(-1500));
process.exit(1);
