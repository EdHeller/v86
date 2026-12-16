#!/usr/bin/env node
// The Rust front end's IDE drives (src/frontend/src/ide.rs): images/linux.iso booted from the CD-ROM drive, a
// command typed at its shell; images/msdos622.img booted from the hard disk, a file written to it and read back.
// Needs build/frontend/v86_front.js and build/v86.wasm.
import fs from "node:fs";
import timers from "node:timers";
import url from "node:url";
const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const front = await import(ROOT + "build/frontend/v86_front.js");
front.initSync({ module: fs.readFileSync(ROOT + "build/frontend/v86_front_bg.wasm") });

/** steps: [command, what the screen shows after it], one after the other */
async function boot(name, config, prompt, steps)
{
    const machine = await front.Machine.create(fs.readFileSync(ROOT + (process.env.CORE || "build/v86.wasm")), {
        memory_size: 64 << 20,
        bios: fs.readFileSync(ROOT + "bios/seabios.bin"),
        vga_bios: fs.readFileSync(ROOT + "bios/vgabios.bin"),
        disable_jit: process.env.JIT === "0",
        ...config,
    });
    const screen = () => machine.screen_text().join("\n");
    const t0 = Date.now();
    let phase = 0, next_look = 0;
    while(Date.now() - t0 < 120000)
    {
        const wait = machine.run_slice();
        if(Date.now() >= next_look)
        {
            next_look = Date.now() + 100;
            if(phase === 0 && prompt.test(screen()))
            {
                console.log(name + ": prompt after " + ((Date.now() - t0) / 1000).toFixed(1) + " s");
                phase = 1;
                machine.send_text(steps[0][0] + "\n");
            }
            else if(phase > 0 && steps[phase - 1][1].test(screen()))
            {
                if(phase === steps.length)
                {
                    console.log(name + ": ok");
                    machine.free();
                    return true;
                }
                machine.send_text(steps[phase][0] + "\n");
                phase++;
            }
        }
        if(wait > 0) await new Promise(r => setTimeout(r, Math.min(wait, 10)));
        else await new Promise(r => timers.setImmediate(r));
    }
    console.log(name + ": FAIL\n" + screen());
    return false;
}

const cd = await boot("cdrom (linux.iso)", { cdrom: fs.readFileSync(ROOT + "images/linux.iso") },
    /^\/root%$/m, [["echo ok$((40+2))", /^ok42$/m]]);
const hd = await boot("hda (msdos622.img)", { hda: fs.readFileSync(ROOT + "images/msdos622.img") },
    /^C:\\>$/m, [["dir c:\\", /COMMAND\s+COM/], ["echo v86w>c:\\w.txt", /w\.txt\n\nC:\\>$/i],
        ["type c:\\w.txt", /^v86w$/m]]);
process.exit(cd && hd ? 0 : 1);
