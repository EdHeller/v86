// Boot Alpine 3.24 virt (x86 or x86_64) on v86 from the ISO's kernel + initramfs and time the workloads of
// workloads.mjs, typed on the serial console.
//   node v86-alpine.mjs --alpine DIR --arch x86|x86_64 [--repo <v86 tree>] [--runs 3]
// DIR holds alpine-virt-3.24.4-<arch>.iso and <arch>/vmlinuz-virt, <arch>/initramfs-virt (the ISO's boot/).
// Needs build/v86.wasm (x86) or build/v64.wasm (x86_64) in the tree. Prints one JSON line per run.
import fs from "node:fs";
import path from "node:path";
import url from "node:url";
import { WORKLOADS } from "./workloads.mjs";

const args = Object.fromEntries(process.argv.slice(2).reduce((a, x, i, all) => (x.startsWith("--") ? a.push([x.slice(2), all[i + 1]]) : 0, a), []));
const repo = args.repo || path.resolve(import.meta.dirname, "../.."), dir = args.alpine, arch = args.arch || "x86", runs = +(args.runs || 1);
const { V86 } = await import(url.pathToFileURL(path.join(repo, "src/main.js")).href);
const file = p => { const b = fs.readFileSync(p); return b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength); };

async function run()
{
    const t0 = performance.now();
    const e = new V86({
        cpu_type: arch,
        wasm_path: path.join(repo, "build/v86.wasm"),        // x86_64 picks v64.wasm beside it
        bios: { buffer: file(path.join(repo, "bios/seabios.bin")) },
        vga_bios: { buffer: file(path.join(repo, "bios/vgabios.bin")) },
        cdrom: { buffer: file(path.join(dir, `alpine-virt-3.24.4-${arch}.iso`)) },
        bzimage: { buffer: file(path.join(dir, arch, "vmlinuz-virt")) },
        initrd: { buffer: file(path.join(dir, arch, "initramfs-virt")) },
        cmdline: "modules=loop,squashfs,sd-mod,usb-storage quiet console=ttyS0 tsc=reliable mitigations=off",
        memory_size: 512 << 20, vga_memory_size: 8 << 20, autostart: true, log_level: 0, disable_speaker: true,
    });
    let out = "";
    // answer busybox ash's cursor position query (ESC [ 6 n) as a terminal would, or its line editor waits for it
    e.add_listener("serial0-output-byte", c => { out += String.fromCharCode(c); if(out.endsWith("\x1b[6n")) e.serial0_send("\x1b[24;1R"); });
    const until = (re, ms) => new Promise((resolve, reject) => {
        const timer = setTimeout(() => { clearInterval(iv); reject(new Error("timeout waiting for " + re + "\n" + out.slice(-2000))); }, ms);
        const iv = setInterval(() => { if(re.test(out)) { clearInterval(iv); clearTimeout(timer); resolve(); } }, 5);
    });
    await until(/login: $/, 900000);
    const result = { emu: `v86-${arch}`, boot: (performance.now() - t0) / 1000 };
    console.error(`  ${result.emu} boot: ${result.boot.toFixed(2)} s`);
    out = "";
    e.serial0_send("root\n");
    await until(/# (\x1b\[6n)?$/, 60000);
    e.serial0_send("stty -echo; uname -m; cat /etc/alpine-release\n");
    await until(/\d+\.\d+\.\d+\r?\n.*# (\x1b\[6n)?$/s, 60000);
    result.uname = out.match(/(i686|x86_64)/)?.[1];
    for(const [name, cmd] of WORKLOADS)
    {
        // wait for the prompt (and its cursor query to be answered) before typing the next command
        await until(/# (\x1b\[6n)?$/, 60000);
        await new Promise(r => setTimeout(r, 200));
        out = "";
        const t = performance.now();
        // BENCH_""END: only the command's output matches, never an echo of the command line
        e.serial0_send(cmd + "; echo BENCH_\"\"END\n");
        await until(/BENCH_END\r?\n/, 1800000);
        result[name] = (performance.now() - t) / 1000;
        console.error(`  ${result.emu} ${name}: ${result[name].toFixed(2)} s`);
    }
    await e.destroy();
    return result;
}

for(let r = 0; r < runs; r++) console.log(JSON.stringify(await run()));
process.exit(0);
