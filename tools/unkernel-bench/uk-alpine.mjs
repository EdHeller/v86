// Boot Alpine 3.24 aarch64 on unkernel (the npm package) and time the workloads of workloads.mjs.
//   node uk-alpine.mjs [--runs 3] [--mem 512] [--no-jit]
// Prints one JSON line per run. "boot" is from createKernel() to the first program run in the guest.
// UK_DIST names the package's dist/ folder (default: ./node_modules/unkernel/dist beside this script).
import path from "node:path";
import { WORKLOADS } from "./workloads.mjs";

const args = process.argv.slice(2);
const opt = (n, d) => { const i = args.indexOf(n); return i < 0 ? d : args[i + 1]; };
const UK = process.env.UK_DIST ?? path.resolve(import.meta.dirname, "node_modules/unkernel/dist");
const { createKernel, fetchDistro } = await import(path.join(UK, "node.mjs"));
const runs = +opt("--runs", "1");
const distro = await fetchDistro("alpine");

async function sh(vm, cmd)
{
    const p = await vm.spawn("sh", ["-c", cmd], { pty: false, user: "root" });
    const out = [];
    const r = [p.stdout.pipeTo(new WritableStream({ write: b => { out.push(Buffer.from(b)); } })), p.stderr.cancel()];
    await p.stdin.close().catch(() => {});
    const end = await p.ended;
    await Promise.allSettled(r);
    if(end.code) throw new Error(`${cmd}: ${JSON.stringify(end)}`);
    return Buffer.concat(out).toString();
}

async function run()
{
    const t0 = performance.now();
    const vm = await createKernel({ distro, memoryMiB: +opt("--mem", "512"), jit: !args.includes("--no-jit"), log: () => {} });
    await vm.exec("true", [], { user: "root", timeout: 60000 });
    const result = { emu: "unkernel-aarch64", boot: (performance.now() - t0) / 1000 };
    result.uname = (await sh(vm, "uname -m")).trim();
    for(const [name, cmd] of WORKLOADS)
    {
        const t = performance.now();
        await sh(vm, cmd);
        result[name] = (performance.now() - t) / 1000;
        console.error(`  ${result.emu} ${name}: ${result[name].toFixed(2)} s`);
    }
    await vm.exec("poweroff", [], { user: "root" }).catch(() => {});
    await Promise.race([vm.exited, new Promise(r => setTimeout(r, 10000))]);
    return result;
}

for(let r = 0; r < runs; r++) console.log(JSON.stringify(await run()));
process.exit(0);
