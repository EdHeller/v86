#!/usr/bin/env node
// build.mjs: makes learncode.erofs, an Alpine Linux 3.24 image for unkernel (https://github.com/pithings/unkernel)
// with the console tools of ../buildroot/build.sh, by booting unkernel's own Alpine image and running setup.sh in it.
//
//   npm install unkernel                  (in this folder, or set UK_DIST to the package's dist/ folder)
//   node build.mjs [--out DIR] [--ca proxy-ca.pem] [--mem 4096] [--mkfs /path/to/mkfs.erofs]
//
// Needs Node 24 or later (JSPI) and a network (Alpine's mirror; the two sources below). The guest reaches the
// network through this host's sockets. --ca: behind a TLS-intercepting proxy, its CA certificates (only those, not a
// bundle with public roots), trusted inside the guest during the build only. Writes DIR/learncode.erofs (default ./out)
// and learncode.id. The guest hands over its tree as a tar, and mkfs.erofs on this host makes the image: erofs-utils
// 1.8 or later built with zstd (`mkfs.erofs --version` lists it; unkernel's kernel does not read lz4 images).
import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const here = import.meta.dirname;
const args = process.argv.slice(2);
const opt = (n, d) => { const i = args.indexOf(n); return i < 0 ? d : args[i + 1]; };
const outDir = path.resolve(opt("--out", path.join(here, "out")));
const ca = opt("--ca");
const memoryMiB = +opt("--mem", "4096");
const mkfs = opt("--mkfs", process.env.MKFS_EROFS || "mkfs.erofs");
const fsck = path.join(path.dirname(mkfs), "fsck.erofs");   // beside it (or found on PATH, like it)
try
{
    const v = execFileSync(mkfs, ["--version"], { encoding: "utf8" });
    if(!/\bzstd\b/.test(v)) throw new Error(`${mkfs} has no zstd compressor (${v.trim().replace(/\n/g, "; ")})`);
}
catch(err)
{
    console.error(`mkfs.erofs with zstd is needed (--mkfs PATH): ${err.message}`);
    process.exit(1);
}

// The sources build.sh uses (same files, same checksums)
const SOURCES = [
    ["https://archive.ubuntu.com/ubuntu/pool/universe/t/tcc/tcc_0.9.27+git20200814.62c30a4a.orig.tar.bz2",
        "d63c113bcdd657f51c8ee197a0b0a24203603313e19a52b5f678d40ab7f5df35"],
    ["https://archive.ubuntu.com/ubuntu/pool/main/s/scowl/wamerican_2020.12.07-4build1_all.deb",
        "69cb601ca0aa3a0750026a81d97b591431047a3823d785a5cc972235ecee69cc"],
];

const UK = process.env.UK_DIST ?? path.join(here, "node_modules/unkernel/dist");
const { createKernel, fetchDistro, directBackend, nodeFs } = await import(path.join(UK, "node.mjs"));

// The folder the guest sees as /mnt/build
const work = fs.mkdtempSync(path.join(os.tmpdir(), "learncode-build-"));
fs.cpSync(path.join(here, "rootfs"), path.join(work, "rootfs"), { recursive: true });
fs.copyFileSync(path.join(here, "setup.sh"), path.join(work, "setup.sh"));
fs.mkdirSync(path.join(work, "dl"));
fs.mkdirSync(path.join(work, "out"));
if(ca) fs.copyFileSync(ca, path.join(work, "proxy-ca.crt"));
const dlCache = path.join(here, "downloads");
fs.mkdirSync(dlCache, { recursive: true });
for(const [url, sha] of SOURCES)
{
    const name = decodeURIComponent(url.split("/").pop());
    const cached = path.join(dlCache, name);
    if(!fs.existsSync(cached))
    {
        console.log(`downloading ${url}`);
        const res = await fetch(url);
        if(!res.ok) throw new Error(`${url}: HTTP ${res.status}`);
        fs.writeFileSync(cached, Buffer.from(await res.arrayBuffer()));
    }
    const got = crypto.createHash("sha256").update(fs.readFileSync(cached)).digest("hex");
    if(got !== sha) throw new Error(`${name}: sha256 ${got}, expected ${sha} (delete ${cached} and retry)`);
    fs.copyFileSync(cached, path.join(work, "dl", name));
}

console.log("booting unkernel's Alpine image");
const vm = await createKernel({
    distro: await fetchDistro("alpine"),
    memoryMiB,
    net: directBackend(),
    mounts: { "/mnt/build": { fs: nodeFs(work) } },
    log: () => {},
});
await vm.exec("true", [], { user: "root", timeout: 60000 });
const t0 = performance.now();
const p = await vm.spawn("sh", ["/mnt/build/setup.sh"], { pty: false, user: "root" });
await p.stdin.close().catch(() => {});
await Promise.all([
    p.stdout.pipeTo(new WritableStream({ write: b => process.stdout.write(b) })),
    p.stderr.pipeTo(new WritableStream({ write: b => process.stderr.write(b) })),
    p.ended,
]);
const end = await p.ended;
await vm.exec("poweroff", [], { user: "root" }).catch(() => {});
await Promise.race([vm.exited, new Promise(r => setTimeout(r, 15000))]);
if(end.code !== 0)
{
    console.error(`setup.sh failed (${JSON.stringify(end)}); the build folder is kept: ${work}`);
    process.exit(1);
}
fs.mkdirSync(outDir, { recursive: true });
// unkernel's settings (guest/lib/image.sh): label kwroot, zstd (lz4 does not read back on its kernel), 128 KiB clusters,
// fragments; owners, modes and hard links from the tar
const img = path.join(outDir, "learncode.erofs");
console.log("mkfs.erofs");
execFileSync(mkfs, ["--quiet", "--tar=f", "-L", "kwroot", "-zzstd,level=15", "-C131072", "-Efragments", img + ".tmp",
    path.join(work, "out", "tree.tar")], { stdio: "inherit" });
execFileSync(fsck, [img + ".tmp"], { stdio: ["ignore", "ignore", "inherit"] });
fs.renameSync(img + ".tmp", img);
fs.copyFileSync(path.join(work, "out", "learncode.id"), path.join(outDir, "learncode.id"));
fs.rmSync(work, { recursive: true, force: true });
const size = fs.statSync(path.join(outDir, "learncode.erofs")).size;
console.log(`${path.join(outDir, "learncode.erofs")}: ${(size / 1048576).toFixed(1)} MiB, ` +
    `id ${fs.readFileSync(path.join(outDir, "learncode.id"), "utf8").trim()}, in ${((performance.now() - t0) / 60000).toFixed(1)} min`);
process.exit(0);
