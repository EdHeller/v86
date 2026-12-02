// Drive unkernel (the npm package) from Node: boot Alpine aarch64 with a data disk, the network and host
// mounts, then run shell commands as root, timing each.
//
//   node uk.mjs [--data FILE [--snapshot]] [--mount HOSTDIR:/guest[:ro]]... [--mem MiB] [--no-net] [--no-jit]
//               [--console] -- 'cmd1' 'cmd2' ...
//
// Prints "#T <ms> boot-to-exec", then each command's output and "#T <ms> <end> <cmd>", then "#exit <how>".
// The data disk is made once with the package's CLI: npx unkernel --data FILE --input '{3}poweroff\n'.
// UK_DIST names the package's dist/ folder (default: ./node_modules/unkernel/dist beside this script).
import path from "node:path";
import { existsSync } from "node:fs";

const UK = process.env.UK_DIST ?? path.resolve(import.meta.dirname, "node_modules/unkernel/dist");
const { createKernel, fetchDistro, directBackend, openDisk, nodeFs } = await import(path.join(UK, "node.mjs"));

const argv = process.argv.slice(2);
const dd = argv.indexOf("--");
const opts = dd < 0 ? argv : argv.slice(0, dd);
const cmds = dd < 0 ? [] : argv.slice(dd + 1);
const opt = (n, d) => { const i = opts.indexOf(n); return i < 0 ? d : opts[i + 1]; };
const flag = (n) => opts.includes(n);

const t0 = performance.now();
const distro = await fetchDistro(opt("--distro", "alpine"));
const disks = [];
const data = opt("--data");
if(data)
{
    if(!existsSync(data)) throw new Error(`no data disk ${data}: create it with the CLI's --data first`);
    disks.push(await openDisk(data, { snapshot: flag("--snapshot") }));
}
const mounts = {};
for(const [i, a] of opts.entries())
{
    if(a !== "--mount") continue;
    const [host, guest, ro] = opts[i + 1].split(":");
    mounts[guest] = { fs: nodeFs(path.resolve(host)), readOnly: ro === "ro" };
}
const verbose = flag("--console");
const vm = await createKernel({
    distro,
    disks,
    net: flag("--no-net") ? undefined : directBackend(),
    memoryMiB: Number(opt("--mem", "2048")),
    jit: !flag("--no-jit"),
    mounts,
    onOutput: verbose ? (b) => process.stderr.write(b) : undefined,
    log: verbose ? (m) => process.stderr.write(m + "\n") : () => {},
});
await vm.exec("true", [], { user: "root", timeout: 60000 });
console.log(`#T ${(performance.now() - t0).toFixed(0)} boot-to-exec`);
let status = 0;
for(const c of cmds)
{
    const t = performance.now();
    const p = await vm.spawn("sh", ["-c", c], { pty: false, user: "root" });
    const outs = [
        p.stdout.pipeTo(new WritableStream({ write: (b) => process.stdout.write(b) })),
        p.stderr.pipeTo(new WritableStream({ write: (b) => process.stderr.write(b) })),
    ];
    await p.stdin.close().catch(() => {});
    const end = await p.ended;
    await Promise.allSettled(outs);
    console.log(`#T ${(performance.now() - t).toFixed(0)} ${JSON.stringify(end)} ${c.slice(0, 80)}`);
    if(end.code) status = end.code;
}
await vm.exec("sync", [], { user: "root" }).catch(() => {});
await vm.exec("poweroff", [], { user: "root" }).catch(() => {});
const ex = await Promise.race([vm.exited, new Promise((r) => setTimeout(() => r({ kind: "timeout" }), 15000))]);
console.log(`#exit ${JSON.stringify(ex)}`);
process.exit(status);
