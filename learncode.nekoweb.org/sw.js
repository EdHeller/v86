// sw.js: offline support for learncode.nekoweb.org
// Must sit at the site root so it can control every page ("/" scope).
// It is only registered after the user clicks "Make available offline".
const CACHE = "learncode-offline";

// The disk images of index.html's two modes. When the user boots a mode online, its images
// are saved and the other mode's are deleted, so the offline copy follows what they use.
// Other images (such as vm.html's) are saved when used and never deleted by this.
const IMAGE_MODES = [
    ["/images/v86-max-env-release-bzImage", "/images/v86-max-env-release-rootfs.cpio.zst", "/images/v86-max-env-release-state.zst"],  // GUI
    ["/images/v86-nogui-bzImage",           "/images/v86-nogui-rootfs.cpio.zst",           "/images/v86-nogui-state.zst"],            // no GUI
];

self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", e => e.waitUntil(self.clients.claim()));

self.addEventListener("fetch", e => {
    const req = e.request;
    const url = new URL(req.url);

    if (req.method !== "GET") return;                    // POST etc.: browser handles it
    if (url.origin !== location.origin) return;          // other sites: browser handles it
    if (req.headers.has("range")) return;                // partial downloads: not cached
    // The downloader in offline.js (and the page's HEAD checks) go straight to the network
    if (req.mode !== "navigate" && (req.cache === "reload" || req.cache === "no-store")) return;

    // The disk images are big and rarely change: use the saved copy if there is one.
    // Everything else: try the network so online users get updates, fall back to the saved copy.
    const strategy = url.pathname.startsWith("/images/") ? cacheFirst : networkFirst;
    e.respondWith(openCache().then(cache => cache ? strategy(req, cache) : fetch(req)));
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

// Delete the saved images of every mode except the one `path` belongs to
async function dropOtherModes(cache, path) {
    if (!IMAGE_MODES.some(mode => mode.includes(path))) return;   // not a mode image
    for (const mode of IMAGE_MODES) {
        if (mode.includes(path)) continue;
        for (const other of mode) await cache.delete(other);
    }
}

async function networkFirst(req, cache) {
    // Pages are looked up by path alone, so "/?slow=false" still finds the saved "/"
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
