// offline.js: loaded by the parent page (index.html).
// The book iframe asks for things with postMessage; this page does the work,
// so the download keeps going while the user moves between book pages.
(function () {
    "use strict";
    const CACHE = "learncode-offline";
    const LIST  = "/offline-files.json";   // made by make_offline_list.py
    const RESULT = "/offline-result.json"; // only ever stored in the cache, never on the server

    let state = { state: "idle" };
    let lastReport = 0;

    function iframeWindow() {
        const f = document.getElementById("book");
        return f && f.contentWindow;
    }

    function report(force) {
        const now = Date.now();
        if (!force && now - lastReport < 200) return;   // at most 5 updates a second
        lastReport = now;
        const w = iframeWindow();
        if (w) w.postMessage({ type: "offline-status", ...state }, location.origin);
    }

    function supported() {
        return "serviceWorker" in navigator && "caches" in window && window.isSecureContext;
    }

    async function currentState() {
        if (state.state !== "idle") return;
        if (!supported()) { state = { state: "unsupported" }; return; }
        try {
            const reg = await navigator.serviceWorker.getRegistration("/");
            if (!reg || !await caches.has(CACHE)) return;
            // the result of the last save, so failures still show after a reload
            const saved = await (await caches.open(CACHE)).match(RESULT);
            state = { state: "done", failed: saved ? (await saved.json()).failed : [] };
        } catch (err) {
            // Firefox throws "The operation is insecure" when service workers are turned off:
            // a private window, or "Delete cookies and site data when Firefox is closed"
            console.warn("Offline mode unavailable:", err);
            state = { state: "unsupported" };
        }
    }

    async function enable() {
        if (state.state === "working") return;
        if (!supported()) { state = { state: "unsupported" }; report(true); return; }

        state = { state: "working", loaded: 0, total: 0, failed: [] };
        report(true);
        try {
            // Open the cache first: if the browser blocks it, don't leave a service worker behind
            const cache = await caches.open(CACHE);
            try {
                await navigator.serviceWorker.register("/sw.js", { scope: "/" });
            } catch (err) {
                console.warn("Offline mode unavailable:", err);
                state = { state: "unsupported" };
                report(true);
                return;
            }
            if (navigator.storage && navigator.storage.persist) navigator.storage.persist();

            // The book and the pages, and what the chosen virtual machine needs (js/vm-select.js: the "vm"
            // cookie, V86 unless it says unkernel; for V86 also its mode, the "slow" cookie set by index.html)
            const engine = /(?:^|; )vm=unkernel(?:;|$)/.test(document.cookie) ? "unkernel" : "v86";
            const mode = /(?:^|; )slow=true(?:;|$)/.test(document.cookie) ? "gui" : "nogui";
            const wanted = f => (!f.engine || f.engine === engine) && (!f.mode || f.mode === mode);
            const all = await (await fetch(LIST, { cache: "no-store" })).json();
            const files = all.filter(wanted);
            state.total = files.reduce((sum, f) => sum + f.size, 0);

            for (const f of files) {
                try {
                    // cache: "reload" skips the browser cache and the service worker, so this
                    // always gets the newest copy (clicking again updates the offline copy)
                    const res = await fetch(f.url, { cache: "reload" });
                    if (res.status !== 200) throw new Error("HTTP " + res.status);
                    await Promise.all([cache.put(f.url, res.clone()), countBytes(res)]);
                } catch (err) {
                    console.warn("Offline: could not save", f.url, err);
                    state.failed.push(f.url);
                }
            }
            // Drop the saved disk images of the other engine and mode (images saved on use stay otherwise)
            for (const f of all) {
                if (f.url.startsWith("/images/") && !wanted(f)) await cache.delete(f.url);
            }
            await cache.put(RESULT, new Response(JSON.stringify({ failed: state.failed })));
            state.state = "done";
        } catch (err) {
            console.error("Offline setup failed:", err);
            // SecurityError: the browser blocks storage for this site (see currentState)
            state = err && err.name === "SecurityError"
                ? { state: "unsupported" }
                : { state: "error", message: String(err) };
        }
        report(true);
    }

    async function countBytes(res) {
        const reader = res.body.getReader();
        for (;;) {
            const { done, value } = await reader.read();
            if (done) return;
            state.loaded += value.length;
            report();
        }
    }

    async function remove() {
        if (state.state === "working") return;
        if (supported()) {
            try {
                const reg = await navigator.serviceWorker.getRegistration("/");
                if (reg) await reg.unregister();
                await caches.delete(CACHE);
            } catch (err) {
                console.warn("Could not remove the offline copy:", err);
            }
        }
        state = { state: "idle" };
        report(true);
    }

    window.addEventListener("message", async e => {
        if (e.origin !== location.origin || e.source !== iframeWindow()) return;
        const type = e.data && e.data.type;
        if (type === "offline-enable") enable();
        else if (type === "offline-remove") remove();
        else if (type === "offline-status-request") { await currentState(); report(true); }
    });
})();
