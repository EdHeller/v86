// vm.js: the virtual machine panel of index.html and vm.html, on unkernel (https://github.com/pithings/unkernel):
// Linux compiled to WebAssembly, running Alpine Linux (aarch64 programs on its own emulated CPU).
//
// The machine boots /images/learncode.erofs (tools/unkernel-alpine in the v86 repository: Alpine 3.24 with the
// console tools of the Buildroot images) as the user guest. Its console is the xterm.js terminal of the panel.
// Files: /mnt/9p in the guest is a folder kept by this page ("Add file to VM", "Get file from emulator").
// Changes to the system live in the guest's memory: a reload starts afresh, unless you saved a state.
//
// This is the unkernel page (unkernel.html, vm-unkernel.html); the site's default is V86 (index.html, vm.html):
// js/vm-select.js and its switchVM() choose.
// Settings in the URL (kept in a cookie, like v86's ?slow=):
//   /?wisp=wss://your.server/path   internet in the guest through a Wisp server; /?wisp= turns it off again
import {
    BaseDisk, ConsoleRouter, HttpBase, MemoryFs, checkSupport, createKernel, decodeSnapshot, encodeSnapshot, wispBackend,
} from "/js/unkernel/web.mjs";

const MANIFEST = "/images/learncode.parts.json";   // the system image's parts (split_image.py)
// The bundled kernel's command line, and the console's user (the image's account guest, password guest)
const CMDLINE = "console=hvc0 rdinit=/init kw.user=guest";
const CACHE = "learncode-offline";          // offline.js and sw.js keep the site here
const WISP_URL = "";                        // a default Wisp server for every visitor (empty: no network)

const $ = id => document.getElementById(id);

function getCookie(name)
{
    const m = document.cookie.match("(?:^|; )" + name + "=([^;]*)");
    return m ? decodeURIComponent(m[1]) : null;
}
function setCookie(name, value, days = 365)
{
    document.cookie = name + "=" + encodeURIComponent(value) + "; max-age=" + days * 86400 + "; path=/; SameSite=Lax";
}

// ?wisp= sets the network's Wisp server (cookie), ?wisp= (empty) clears it. (?slow=, v86's mode: vm-select.js.)
(function urlSettings()
{
    const url = new URL(location.href);
    let changed = false;
    if(url.searchParams.has("wisp"))
    {
        const w = url.searchParams.get("wisp");
        if(w) setCookie("wisp", w); else setCookie("wisp", "", -1);
        url.searchParams.delete("wisp");
        changed = true;
    }
    if(changed) history.replaceState(null, "", url);
})();
const wispUrl = getCookie("wisp") || WISP_URL;

// ── the terminal ─────────────────────────────────────────────────────────────
const term = new window.Terminal({
    allowProposedApi: true,
    cursorBlink: true,
    scrollback: 10000,
    fontSize: 14,
    fontFamily: "ui-monospace, 'Cascadia Mono', 'DejaVu Sans Mono', Menlo, Consolas, monospace",
});
try
{
    // joins emoji sequences (flags, skin tones, ZWJ families) into one 2-cell character
    term.loadAddon(new window.UnicodeGraphemesAddon.UnicodeGraphemesAddon());
    term.unicode.activeVersion = "15-graphemes";
}
catch(e) { console.warn("xterm.js grapheme add-on not active:", e); }
const fit = new window.FitAddon.FitAddon();
term.loadAddon(fit);
term.open($("terminal"));
window.vmTerminal = term;                   // for scripts and the browser console
window.vmIsLoaded = () => !!vm;             // vm-select.js asks before switchVM() throws a machine away

function fitTerminal()
{
    const box = $("terminal");
    if(!box || !box.offsetParent || !box.clientWidth || !box.clientHeight) return;   // panel hidden
    try { fit.fit(); } catch(e) {}
}
new ResizeObserver(fitTerminal).observe($("screen_box"));
fitTerminal();

// A fix for xterm.js clear handling, mirroring the system xterm: "clear" (ESC[H ESC[J) also drops the
// scrollback (ESC[3J). The guest's output can split the sequence, so a partial match is held back briefly.
const CLEAR = "\x1b[H\x1b[J", CLEAR_ALL = "\x1b[H\x1b[0J\x1b[3J";
let held = "", heldTimer = null;
function writeTerminal(text)
{
    clearTimeout(heldTimer);
    let s = (held + text).split(CLEAR).join(CLEAR_ALL);
    held = "";
    for(let k = Math.min(CLEAR.length - 1, s.length); k > 0; k--)
    {
        if(CLEAR.startsWith(s.slice(-k))) { held = s.slice(-k); s = s.slice(0, -k); break; }
    }
    if(s) term.write(s);
    if(held) heldTimer = setTimeout(() => { if(held) { term.write(held); held = ""; } }, 30);
}
const note = text => term.write("\r\n\x1b[90m" + text + "\x1b[0m\r\n");

term.onData(data =>
{
    if(vm && !paused) vm.write(data);
});
term.onResize(({ cols, rows }) => { if(vm) vm.resize(cols, rows); });
term.writeln("\x1b[90mClick \"Load Virtual Machine\" to start Linux.\x1b[0m");

// ── /mnt/9p: files to and from the guest, kept by this page (also across restarts) ──
const files = new MemoryFs();

// ── loading bar and messages ─────────────────────────────────────────────────
function showStatus(text, percent)
{
    $("vm_loading").style.display = "block";
    $("vm_loading_text").textContent = text;
    const bar = $("vm_loading_bar");
    bar.style.display = "";
    if(percent === undefined) bar.removeAttribute("value"); else bar.value = percent;
}
function hideStatus() { $("vm_loading").style.display = "none"; }
function showLoadError(problem)
{
    $("vm_loading").style.display = "block";
    $("vm_loading_bar").style.display = "none";
    const text = $("vm_loading_text");
    text.textContent = problem.text;
    if(problem.link)
    {
        const a = document.createElement("a");
        a.href = problem.link.href;
        a.textContent = problem.link.text;
        text.append(" ", a);
    }
}
function setBorder(color) { $("screen_container").style.border = ".3vh solid " + color; }

// The kernel log, for the Debug panel
const kernelLog = [];
function logLine(line)
{
    kernelLog.push(line);
    if(kernelLog.length > 400) kernelLog.splice(0, kernelLog.length - 400);
    if(debug) renderLog();
}
function renderLog()
{
    const pre = $("kernel_log");
    const atEnd = pre.scrollTop + pre.clientHeight >= pre.scrollHeight - 4;
    pre.textContent = kernelLog.join("\n");
    if(atEnd) pre.scrollTop = pre.scrollHeight;
}

// v86 versions retried failed downloads forever; the SDK fails, but a clear reason is better: check first
// that the image can be loaded (saved for offline use, or reachable on the server).
async function checkImage()
{
    let cache = null;
    try { if(window.caches && await caches.has(CACHE)) cache = await caches.open(CACHE); }
    catch(err) {}   // the browser blocks storage: just ask the server
    if(cache && await cache.match(MANIFEST)) return null;
    try
    {
        const res = await fetch(MANIFEST, { method: "HEAD", cache: "no-store" });
        if(!res.ok) return { text: "Can't load the virtual machine: the server doesn't have " + MANIFEST + " (HTTP " + res.status + ")." };
    }
    catch(err)
    {
        return { text: "Can't load the virtual machine: you're offline and it isn't saved for offline use. Connect to the internet and try again." };
    }
    return null;
}

// ── booting ──────────────────────────────────────────────────────────────────
let vm = null;            // the running machine (KernelHandle)
let paused = null;        // { release, held } while paused
let debug = false;
let bootStarted = 0;

function onProgress(p)
{
    if(p.stage === "download")
    {
        const mb = n => (n / 1048576).toFixed(1);
        if(p.total) showStatus("Downloading Linux  " + Math.floor(p.loaded / p.total * 100) + "%  (" + mb(p.loaded) + " of " + mb(p.total) + " MB)", Math.min(100, p.loaded / p.total * 100));
        else showStatus("Downloading Linux  " + mb(p.loaded) + " MB");
    }
    else if(p.stage === "compile") showStatus("Preparing the emulator…");
    else if(p.stage === "memory") showStatus("Reserving memory…");
    else if(p.stage === "start") showStatus("Starting Linux…");
}

// The system image, as parts of at most 24 MiB (split_image.py; images/learncode.parts.json lists them): git and
// some hosts refuse files over 100 MB or less. Each part is read in pieces as the machine needs them (HTTP Range
// requests: a few MB for a boot); from a server that can't send pieces (python3 -m http.server is one), the parts
// are downloaded whole once and kept in memory. Either way the guest sees one disk.
let imageBase = null;       // the image as a DiskBase, kept for Restart and Load state
async function imageSource()
{
    if(!imageBase) imageBase = await openImage();
    return new BaseDisk(imageBase);
}

async function openImage()
{
    const res = await fetch(MANIFEST, { cache: "no-cache" });
    if(!res.ok) throw new Error(MANIFEST + ": HTTP " + res.status);
    const manifest = await res.json();
    const parts = manifest.parts;
    const log = msg => logLine("[host] " + msg);
    const probe = await fetch(parts[0].url, { headers: { range: "bytes=0-0" }, cache: "no-cache" });
    if(probe.status === 206)
    {
        probe.body && probe.body.cancel().catch(() => {});
        const bases = await Promise.all(parts.map(p => HttpBase.open(p.url, { log })));
        bases.forEach((b, i) => { if(b.size !== parts[i].size) throw new Error(parts[i].url + ": " + b.size + " bytes, the list says " + parts[i].size); });
        return joinParts(bases, manifest);
    }
    if(!probe.ok) throw new Error(parts[0].url + ": HTTP " + probe.status);
    // The whole first part came instead of one byte: download them all whole (that response is the first)
    const bytes = new Uint8Array(manifest.size);
    const mb = n => (n / 1048576).toFixed(1);
    let loaded = 0;
    for(const [i, part] of parts.entries())
    {
        const r = i === 0 ? probe : await fetch(part.url, { cache: "no-cache" });
        if(!r.ok) throw new Error(part.url + ": HTTP " + r.status);
        const reader = r.body.getReader();
        const start = loaded;
        for(;;)
        {
            const { done, value } = await reader.read();
            if(done) break;
            if(loaded + value.length > start + part.size) throw new Error(part.url + ": longer than the list says");
            bytes.set(value, loaded);
            loaded += value.length;
            showStatus("Downloading the system image  " + Math.floor(loaded / manifest.size * 100) + "%  (" + mb(loaded) + " of " +
                mb(manifest.size) + " MB; this server can't send it in pieces)", loaded / manifest.size * 100);
        }
        if(loaded !== start + part.size) throw new Error(part.url + ": shorter than the list says");
    }
    log("the server sent whole files (no Range support): the image, " + mb(bytes.length) + " MB, is in memory");
    return { size: bytes.length, identity: "learncode.erofs " + manifest.sha256, read: (off, len) => bytes.subarray(off, off + len) };
}

// One DiskBase over the parts, in order (a read across the end of a part takes the rest from the next)
function joinParts(bases, manifest)
{
    const starts = [];
    let size = 0;
    for(const b of bases) { starts.push(size); size += b.size; }
    if(size !== manifest.size) throw new Error(MANIFEST + ": the parts make " + size + " bytes, not " + manifest.size);
    const partAt = pos => { let i = bases.length - 1; while(i > 0 && starts[i] > pos) i--; return i; };
    return {
        size,
        identity: "learncode.erofs " + manifest.sha256,
        async read(off, len)
        {
            let i = partAt(off);
            if(off - starts[i] + len <= bases[i].size) return bases[i].read(off - starts[i], len);
            const out = new Uint8Array(len);
            for(let done = 0; done < len;)
            {
                const pos = off + done;
                i = partAt(pos);
                const n = Math.min(len - done, bases[i].size - (pos - starts[i]));
                out.set(await bases[i].read(pos - starts[i], n), done);
                done += n;
            }
            return out;
        },
    };
}

async function boot(restore)
{
    let up = false;
    const router = new ConsoleRouter({
        onKernelLine(line, info)
        {
            logLine(line);
            if(info.important) term.write("\r\n\x1b[31m" + line + "\x1b[0m\r\n");
        },
        onUserOutput(text)
        {
            if(!up) { up = true; hideStatus(); setBorder("green"); }
            writeTerminal(text);
        },
    });
    bootStarted = Date.now();
    const v = await createKernel({
        distro: await imageSource(),
        cmdline: CMDLINE,
        consoleSize: { cols: term.cols, rows: term.rows },
        mounts: { "/mnt/9p": files },
        net: wispUrl ? wispBackend(wispUrl) : undefined,
        restore,
        onOutput: bytes => router.write(bytes),
        onProgress,
        log: msg => logLine("[host] " + msg),
    });
    vm = window.vm = v;
    if(restore) { up = true; hideStatus(); setBorder("green"); }
    v.exited.then(result => machineEnded(v, result));
    showRunning();
    term.focus();
    return v;
}

function machineEnded(v, result)
{
    if(v !== vm) return;            // replaced on purpose (Restart, Load state)
    vm = window.vm = null;
    paused = null;
    setBorder("gray");
    showStopped();
    if(result.kind === "halt" && result.code === 2)      // reboot in the guest
    {
        note("Restarting…");
        boot().catch(bootFailed);
        return;
    }
    const why = result.kind === "halt" && result.code === 0 ? "The virtual machine is powered off." :
        result.kind === "panic" ? "The Linux kernel stopped with an error (" + result.reason + ")." :
        "The virtual machine stopped (" + (result.reason || result.kind) + ").";
    note(why + " Click Restart to start it again.");
}

function bootFailed(err)
{
    console.error(err);
    vm = window.vm = null;
    showLoadError({ text: "The virtual machine did not start: " + (err && err.message || err) });
    showStopped();
}

async function startVM()
{
    const button = $("startVM");
    button.disabled = true;
    $("vm_loading").style.display = "none";
    showStatus("Checking your browser…");
    const support = await checkSupport().catch(err => ({ ok: false, problems: [String(err)] }));
    if(!support.ok)
    {
        button.disabled = false;
        showLoadError({ text: "This browser can't run the virtual machine (" + support.problems.join("; ") +
            "). It needs WebAssembly with JSPI: a current Chrome, Edge, Firefox or Safari." });
        return;
    }
    const problem = await checkImage();
    if(problem) { button.disabled = false; showLoadError(problem); return; }
    term.reset();
    button.textContent = "Stop";
    button.onclick = toggleRun;
    button.disabled = false;
    try { await boot(); }
    catch(err) { bootFailed(err); }
}

// Stop and Start: the machine waits at a consistent point (the SDK saves it in memory and holds it there)
function toggleRun()
{
    if(!vm) return;
    if(paused) { paused.release("continue"); return; }
    let release;
    const decision = new Promise(r => { release = r; });
    paused = { release, held: false };
    $("startVM").disabled = true;
    const v = vm;
    v.snapshot({
        commit: () => { paused.held = true; $("startVM").disabled = false; $("startVM").textContent = "Start"; setBorder("yellow"); },
        hold: () => decision,
    }).then(() =>
    {
        if(v !== vm) return;
        paused = null;
        $("startVM").disabled = false;
        $("startVM").textContent = "Stop";
        setBorder("green");
        term.focus();
    }, err =>
    {
        paused = null;
        $("startVM").disabled = false;
        $("startVM").textContent = "Stop";
        $("state_status").textContent = "Could not stop: " + err.message;
    });
}

function showRunning()
{
    const b = $("startVM");
    b.textContent = "Stop";
    b.onclick = toggleRun;
    b.disabled = false;
    $("p9").style.display = "flex";
}
function showStopped()
{
    const b = $("startVM");
    b.textContent = "Load Virtual Machine";
    b.onclick = startVM;
    b.disabled = false;
}

async function stopMachine()
{
    const v = vm;
    vm = window.vm = null;
    if(paused) { paused.release("stop"); paused = null; }
    if(v) { try { await v.stop(); } catch(err) {} }
}

async function restart()
{
    await stopMachine();
    term.reset();
    showStatus("Restarting…");
    try { await boot(); }
    catch(err) { bootFailed(err); }
}

// ── save and load a state: the whole machine (memory, devices) to a file and back ──
// A state loads only on this site's kernel and image (the same unkernel.wasm and learncode.erofs).
async function saveState()
{
    const say = text => { $("state_status").textContent = text; };
    if(!vm) { say("Load the virtual machine first"); return; }
    if(paused) { say("Start the machine first"); return; }
    try
    {
        say("Saving…");
        const bytes = encodeSnapshot(await vm.snapshot({ dropCaches: true }));
        let blob = new Blob([bytes]);
        let name = "learncode-state.bin";
        if(window.CompressionStream)
        {
            say("Compressing…");
            blob = await new Response(blob.stream().pipeThrough(new CompressionStream("gzip"))).blob();
            name += ".gz";
        }
        download(blob, name);
        say("Saved " + name + " (" + (blob.size / 1048576).toFixed(1) + " MB)");
    }
    catch(err) { say("Save failed: " + err.message); }
}

async function loadState(file)
{
    const say = text => { $("state_status").textContent = text; };
    try
    {
        say("Loading " + file.name + "…");
        let buf = await file.arrayBuffer();
        const head = new Uint8Array(buf, 0, 2);
        if(head[0] === 0x1F && head[1] === 0x8B)
        {
            say("Decompressing…");
            buf = await new Response(new Blob([buf]).stream().pipeThrough(new DecompressionStream("gzip"))).arrayBuffer();
        }
        const snapshot = decodeSnapshot(new Uint8Array(buf));
        if(!(await checkImage() === null)) { say("Load failed: the system image can't be loaded"); return; }
        await stopMachine();
        term.reset();
        await boot(snapshot);
        note("Loaded " + file.name + ". Press Enter for a prompt.");
        say("Loaded " + file.name);
    }
    catch(err)
    {
        say("Load failed: " + err.message);
        if(!vm) showStopped();
    }
}

function download(blob, name)
{
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = name;
    document.body.appendChild(a);
    a.click();
    setTimeout(() => { a.remove(); URL.revokeObjectURL(a.href); }, 60000);
}

// ── files: "Add file to VM" puts files in /mnt/9p; "Get file from emulator" takes one from there ──
function listFiles(dir = "/", out = [])
{
    for(const name of files.list(dir))
    {
        const p = (dir === "/" ? "" : dir) + "/" + name;
        const st = files.stat(p);
        if(st && st.type === "dir") listFiles(p, out); else out.push(p.slice(1));
    }
    return out;
}
function refreshFileList()
{
    const list = $("p9_files");
    if(!list) return;
    list.replaceChildren(...listFiles().sort().map(name => Object.assign(document.createElement("option"), { value: name })));
}
files.onChange(() => refreshFileList());

$("fileinput").addEventListener("change", async event =>
{
    const chosen = [...event.target.files];
    event.target.value = "";            // allow adding the same file again
    const added = [];
    for(const file of chosen)
    {
        try { files.writeFile("/" + file.name, new Uint8Array(await file.arrayBuffer())); added.push(file.name); }
        catch(err) { console.error("Adding a file failed:", err); alert("Could not add " + file.name + ": " + err.message); }
    }
    refreshFileList();
    if(added.length) $("state_status").textContent = "Added to /mnt/9p: " + added.join(", ");
    term.focus();
});
$("add_file").addEventListener("click", () => $("fileinput").click());
$("downloadfile").addEventListener("keydown", event =>
{
    if(event.isComposing || event.key !== "Enter") return;
    const input = event.target;
    const name = input.value.trim().replace(/^\/mnt\/9p\//, "").replace(/^\/+/, "");   // a path inside /mnt/9p
    if(!name) return;
    try { download(new Blob([files.readFile("/" + name)]), name.split("/").pop()); }
    catch(err) { alert("Not found in /mnt/9p: " + name); }
    input.blur();
    term.focus();
});

// ── the other buttons ────────────────────────────────────────────────────────
function toggleDebug()
{
    debug = !debug;
    $("debug_button").textContent = debug ? "Debug: Off" : "Debug: On";
    $("runtime_infos").style.display = debug ? "block" : "none";
    if(debug) { updateInfo(); renderLog(); }
}

function formatTime(s)
{
    const pad = n => String(n).padStart(2, "0");
    if(s < 60) return s + "s";
    if(s < 3600) return (s / 60 | 0) + "m " + pad(s % 60) + "s";
    return (s / 3600 | 0) + "h " + pad((s / 60 | 0) % 60) + "m " + pad(s % 60) + "s";
}
function updateInfo()
{
    if(!debug) return;
    const set = (id, text) => { $(id).textContent = text; };
    if(!vm) { set("info_state", "not running"); return; }
    let s;
    try { s = vm.stats(); } catch(err) { return; }
    const mb = n => (n / 1048576).toFixed(1) + " MB";
    set("info_state", paused ? "stopped" : "running");
    set("running_time", formatTime(Math.round((s.uptimeMs || 0) / 1000)));
    set("info_memory", vm.memoryMiB + " MiB");
    set("info_disk_read", mb(s.block ? s.block.bytesRead : 0));
    set("info_jit", s.jit ? (s.jit.enabled ? s.jit.compiled + " blocks compiled, " + mb(s.jit.bytes) : "off") : "-");
    $("info_network").style.display = s.net && wispUrl ? "block" : "none";
    if(s.net && wispUrl) { set("info_network_rx", s.net.rx); set("info_network_tx", s.net.tx); }
}
setInterval(updateInfo, 1000);

function saveTerminalText()
{
    const buf = term.buffer.active;
    const lines = [];
    for(let i = 0; i < buf.length; i++) lines.push(buf.getLine(i).translateToString(true));
    while(lines.length && !lines[lines.length - 1]) lines.pop();
    download(new Blob([lines.join("\n") + "\n"], { type: "text/plain" }), "terminal.txt");
}

function fullscreen()
{
    const el = $("VM_container");
    (document.fullscreenElement ? document.exitFullscreen() : el.requestFullscreen()).catch(() => {});
}

// The book's toolbar button (bookjs-vibe.js) shows and hides the panel through toggleShow()
let shown = $("VM_container").style.display !== "none";
window.toggleShow = function toggleShow()
{
    shown = !shown;
    $("VM_container").style.display = shown ? "flex" : "none";
    if(shown) { fitTerminal(); term.focus(); }
};

$("startVM").onclick = startVM;
$("fullscreen_button").addEventListener("click", fullscreen);
$("debug_button").addEventListener("click", toggleDebug);
$("ctrlc_button").addEventListener("click", () => { if(vm && !paused) vm.write("\x03"); term.focus(); });
$("restart_button").addEventListener("click", () => { if(vm) restart(); else startVM(); });
$("save_state").addEventListener("click", saveState);
$("load_state").addEventListener("click", () => $("load_state_file").click());
$("load_state_file").addEventListener("change", event =>
{
    const file = event.target.files[0];
    event.target.value = "";
    if(file) loadState(file);
});
$("save_text").addEventListener("click", saveTerminalText);
$("screen_container").addEventListener("click", () => term.focus());
document.addEventListener("fullscreenchange", () => setTimeout(fitTerminal, 50));
if(wispUrl) $("info_wisp").textContent = "Network: " + wispUrl;

// vm-unkernel.html shows the panel by itself: start at once when it asks (?autostart)
if(new URLSearchParams(location.search).has("autostart")) startVM();
