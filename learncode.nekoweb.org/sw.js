// sw.js: offline support for learncode.nekoweb.org
// Must sit at the site root so it can control every page ("/" scope).
// It is only registered after the user clicks "Make available offline".
const CACHE = "learncode-offline";

// V86's disk images, by mode (index.html): when the user boots a mode online, its images are saved and the other
// mode's are deleted, so the offline copy follows what they use. Other images are never deleted by this.
const IMAGE_MODES = [
    ["/images/v86-max-env-release-bzImage", "/images/v86-max-env-release-rootfs.cpio.zst", "/images/v86-max-env-release-state.zst"],  // GUI
    ["/images/v86-nogui-bzImage",           "/images/v86-nogui-rootfs.cpio.zst",           "/images/v86-nogui-state.zst"],            // no GUI
];
const isV86Image = path => IMAGE_MODES.some(mode => mode.includes(path));

self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", e => e.waitUntil(self.clients.claim()));

self.addEventListener("fetch", e => {
    const req = e.request;
    const url = new URL(req.url);

    if (req.method !== "GET") return;                    // POST, HEAD etc.: browser handles it
    if (url.origin !== location.origin) return;          // other sites: browser handles it
    // The downloader in offline.js (and the page's checks) go straight to the network
    if (req.mode !== "navigate" && (req.cache === "reload" || req.cache === "no-store")) return;

    // The disk images are big and rarely change. v86 downloads its images whole: use the saved copy if
    // there is one (and save it on first use). unkernel reads its image in pieces (Range requests): answer
    // them from the saved copy if there is one. Everything else: try the network so online users get
    // updates, fall back to the saved copy.
    if (isV86Image(url.pathname)) {
        if (req.headers.has("range")) return;            // partial downloads: not cached
        e.respondWith(openCache().then(cache => cache ? cacheFirst(req, cache) : fetch(req)));
        return;
    }
    if (url.pathname.startsWith("/images/")) {
        e.respondWith(openCache().then(cache => cache ? fromSavedImage(req, url, cache) : fetch(req)));
        return;
    }
    if (req.headers.has("range")) return;                // other partial downloads: not cached
    e.respondWith(openCache().then(cache => cache ? networkFirst(req, cache) : fetch(req)));
});

// The browser can block storage for a site (Firefox does for some settings and addresses).
// Then the worker just passes requests to the network instead of breaking the page.
async function openCache() {
    try {
        return await caches.open(CACHE);
    } catch (err) {
        return null;
    }
}

// A saved image (offline.js saves it whole): the bytes asked for, as a server with Range support sends
// them (206, Content-Range with the total size, the same ETag and Last-Modified on every piece: unkernel
// checks that the file did not change between reads). Not saved: the network, and nothing is kept.
const blobs = new Map();   // path -> { key, blob } of the saved response (disk-backed: reading a piece reads only it)
async function fromSavedImage(req, url, cache) {
    const hit = await cache.match(url.pathname, { ignoreSearch: true });
    if (!hit) return fetch(req);
    const range = req.headers.get("range");
    if (!range) return hit;
    // keyed by the saved copy's version too: saving the site again replaces it
    const key = url.pathname + " " + (hit.headers.get("ETag") || hit.headers.get("Last-Modified") || hit.headers.get("Content-Length"));
    let entry = blobs.get(url.pathname);
    if (!entry || entry.key !== key) {
        entry = { key, blob: await hit.clone().blob() };
        blobs.set(url.pathname, entry);   // one per file (the image comes in parts)
    }
    const blob = entry.blob;
    const size = blob.size;
    const m = /^bytes=(\d*)-(\d*)$/.exec(range.trim());
    let start, end;
    if (m && m[1] !== "") {
        start = Number(m[1]);
        end = m[2] === "" ? size - 1 : Math.min(Number(m[2]), size - 1);
    } else if (m && m[2] !== "") {
        start = Math.max(0, size - Number(m[2]));     // bytes=-N: the last N bytes
        end = size - 1;
    }
    if (start === undefined || start > end || start >= size) {
        return new Response(null, { status: 416, statusText: "Range Not Satisfiable",
            headers: { "Content-Range": `bytes */${size}` } });
    }
    const headers = new Headers({
        "Content-Type": hit.headers.get("Content-Type") || "application/octet-stream",
        "Content-Range": `bytes ${start}-${end}/${size}`,
        "Content-Length": String(end - start + 1),
        "Accept-Ranges": "bytes",
    });
    for (const h of ["ETag", "Last-Modified"]) {
        if (hit.headers.has(h)) headers.set(h, hit.headers.get(h));
    }
    return new Response(blob.slice(start, end + 1), { status: 206, statusText: "Partial Content", headers });
}

async function cacheFirst(req, cache) {
    const hit = await cache.match(req, { ignoreSearch: true });
    if (hit) return hit;
    const res = await fetch(req);
    if (res.status === 200) {
        const path = new URL(req.url).pathname;
        cache.put(path, res.clone())
            .then(() => dropOtherModes(cache, path))
            .catch(() => {});
    }
    return res;
}

// Delete the saved v86 images of every mode except the one `path` belongs to
async function dropOtherModes(cache, path) {
    for (const mode of IMAGE_MODES) {
        if (mode.includes(path)) continue;
        for (const other of mode) await cache.delete(other);
    }
}

async function networkFirst(req, cache) {
    // Pages are looked up by path alone, so "/?slow=true" or "/unkernel.html?book=..." still find the saved page
    const hit = req.mode === "navigate"
        ? await cache.match(new URL(req.url).pathname)
        : await cache.match(req);
    try {
        // Connected to wifi with no internet can hang for a long time,
        // so give up on the network after 4 s when a saved copy exists.
        const res = await withTimeout(fetch(req), hit ? 4000 : 0);
        if (res.status === 200) cache.put(req, res.clone());
        return res;
    } catch (err) {
        if (hit) return hit;
        if (req.mode === "navigate") {
            const notFound = await cache.match("/not_found.html");
            if (notFound) return notFound;
        }
        throw err;
    }
}

function withTimeout(promise, ms) {
    if (!ms) return promise;
    return Promise.race([
        promise,
        new Promise((_, reject) => setTimeout(() => reject(new Error("timeout")), ms)),
    ]);
}
