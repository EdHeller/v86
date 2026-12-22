#!/usr/bin/env node
// A local server for testing the site's profiles: the repository at http://127.0.0.1:PORT/, and /images/<path> from
// images/ or, when it is not there, from the site's image host (UPSTREAM, default https://i.copy.sh/, which sends no
// CORS headers: the page cannot fetch it itself). Whole files up to CACHE_MAX bytes are downloaded once into
// CACHE_DIR (default images/upstream/) and served from there; larger ones are passed through range by range.
// Range requests and HEAD are answered. DELAY_MS delays every image (a slow network). Run with NODE_USE_ENV_PROXY=1 where outbound HTTPS needs the proxy.
// Usage: node tools/port/os_server.mjs [port]; import { start } for tests.
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import url from "node:url";

const ROOT = url.fileURLToPath(new URL("../../", import.meta.url));
const UPSTREAM = process.env.UPSTREAM || "https://i.copy.sh/";
const CACHE_DIR = process.env.CACHE_DIR || ROOT + "images/upstream/";
const CACHE_MAX = +(process.env.CACHE_MAX || 300 << 20);
// (DELAY_MS: every answer under /images/ that long late, as over a slow network)
const DELAY_MS = +(process.env.DELAY_MS || 0);
const TYPES = { ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".wasm": "application/wasm",
    ".css": "text/css", ".json": "application/json" };

export const stats = { fetched: new Map(), errors: new Map(), bytes: 0 };
const downloading = new Map();

/** The whole upstream file into the cache (once); its path, or null when it is too large or missing */
async function cached(name)
{
    const file = path.join(CACHE_DIR, name);
    if(!file.startsWith(CACHE_DIR)) return null;
    if(fs.existsSync(file)) return file;
    if(downloading.has(name)) return downloading.get(name);
    const job = (async () => {
        // (identity: Node asks for brotli by default, and i.copy.sh's compressed answer has no Content-Length)
        const head = await fetch(UPSTREAM + name, { method: "HEAD", headers: { "accept-encoding": "identity" } });
        const size = +head.headers.get("content-length");
        if(!head.ok) { stats.errors.set(name, head.status); return null; }
        if(!size || size > CACHE_MAX) return null;
        const response = await fetch(UPSTREAM + name);
        if(!response.ok) { stats.errors.set(name, response.status); return null; }
        const data = Buffer.from(await response.arrayBuffer());
        fs.mkdirSync(path.dirname(file), { recursive: true });
        fs.writeFileSync(file + ".part", data);
        fs.renameSync(file + ".part", file);
        stats.fetched.set(name, data.length);
        stats.bytes += data.length;
        return file;
    })().catch(e => { stats.errors.set(name, e.message); return null; }).finally(() => downloading.delete(name));
    downloading.set(name, job);
    return job;
}

function send_file(request, response, file)
{
    const size = fs.statSync(file).size;
    const type = TYPES[path.extname(file)] || "application/octet-stream";
    const range = /^bytes=(\d+)-(\d*)$/.exec(request.headers.range || "");
    const headers = { "Content-Type": type, "Accept-Ranges": "bytes", "Access-Control-Allow-Origin": "*" };
    if(range)
    {
        const start = +range[1], end = Math.min(range[2] ? +range[2] : size - 1, size - 1);
        response.writeHead(206, { ...headers, "Content-Range": `bytes ${start}-${end}/${size}`, "Content-Length": end - start + 1 });
        if(request.method === "HEAD") return response.end();
        fs.createReadStream(file, { start, end }).pipe(response);
        return;
    }
    response.writeHead(200, { ...headers, "Content-Length": size });
    if(request.method === "HEAD") return response.end();
    fs.createReadStream(file).pipe(response);
}

/** A large upstream file: the request passed on (with its range), the answer streamed back */
async function pass_through(request, response, name)
{
    const headers = {};
    if(request.headers.range) headers.range = request.headers.range;
    const upstream = await fetch(UPSTREAM + name, { method: request.method, headers });
    const out = { "Content-Type": "application/octet-stream", "Accept-Ranges": "bytes", "Access-Control-Allow-Origin": "*" };
    for(const h of ["content-length", "content-range"]) if(upstream.headers.get(h)) out[h] = upstream.headers.get(h);
    if(!upstream.ok) stats.errors.set(name, upstream.status);
    response.writeHead(upstream.status, out);
    if(request.method === "HEAD" || !upstream.body) return response.end();
    const data = Buffer.from(await upstream.arrayBuffer());
    stats.bytes += data.length;
    response.end(data);
}

export function start(port = 0)
{
    const server = http.createServer(async (request, response) =>
    {
        try
        {
            const pathname = decodeURIComponent(new URL(request.url, "http://x").pathname);
            const file = path.join(ROOT, pathname);
            if(!file.startsWith(ROOT)) { response.writeHead(403); response.end(); return; }
            if(!pathname.startsWith("/images/") && fs.existsSync(file) && fs.statSync(file).isFile()) return send_file(request, response, file);
            if(pathname.startsWith("/images/") && DELAY_MS) await new Promise(resolve => setTimeout(resolve, DELAY_MS));
            if(fs.existsSync(file) && fs.statSync(file).isFile()) return send_file(request, response, file);
            if(pathname.startsWith("/images/"))
            {
                const name = pathname.slice("/images/".length);
                const local = await cached(name);
                if(local) return send_file(request, response, local);
                if(stats.errors.has(name)) { response.writeHead(404); response.end(); return; }
                return await pass_through(request, response, name);
            }
            response.writeHead(404);
            response.end();
        }
        catch(e)
        {
            if(!response.headersSent) response.writeHead(502);
            response.end();
        }
    });
    return new Promise(resolve => server.listen(port, "127.0.0.1", () => resolve(server)));
}

if(process.argv[1] && url.fileURLToPath(import.meta.url) === path.resolve(process.argv[1]))
{
    const server = await start(+process.argv[2] || 8000);
    console.log(`http://127.0.0.1:${server.address().port}/index.html (images from ${UPSTREAM}, cached in ${CACHE_DIR})`);
}
