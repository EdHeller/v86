# learncode.nekoweb.org with two virtual machines: V86 and unkernel

Before trying a new version in a browser that had the old one: clear the browser cache (Ctrl+Shift+R, or DevTools >
Network > "Disable cache") and, if you used "Make this site available offline", remove the offline copy (the book's
button, or DevTools > Application > Service workers > Unregister, and Storage > Clear site data).

The site runs either virtual machine; V86 is the default:

- **V86**: your original pages, `index.html`, `vm.html` and `css/vm.css`, with only the switch added (the
  vm-select.js line, `vmIsLoaded`, a "Switch to unkernel" button). The Buildroot images go in `images/` as before
  (`v86-nogui-*`, `v86-max-env-release-*`); they are not in this branch.
- **unkernel** (https://github.com/pithings/unkernel): Linux 7.3 compiled to WebAssembly, booting Alpine Linux 3.24
  with the tools of the Buildroot images (`learncode.erofs`, made by `tools/unkernel-alpine` in the v86 repository,
  branch `Vibe-Claude-rust`). Pages: `unkernel.html` (with the book), `vm-unkernel.html`, `css/vm-unkernel.css`.

Upload the folder `learncode.nekoweb.org/`. Branch `learncode-v86` is the site before unkernel; this branch is that
plus unkernel (`git diff learncode-v86 learncode-v86-unkernel` shows the changes).

## Switching from the book

`js/vm-select.js` (loaded first by all four pages) gives the page a function the book can call through `parent`:

    switchVM("v86")              V86 (in the GUI or no-GUI mode chosen before; the default)
    switchVM("v86", "gui")       V86 in GUI mode; "nogui" for no-GUI mode
    switchVM("unkernel")         unkernel
    switchVM()                   the other one
    currentVM                    "unkernel" or "v86"

A link in the book's Markdown (inline HTML, the same pattern as the book's existing toggleShow links):

    <a href="/?vm=v86" target="_top" onclick="try { if (typeof parent.switchVM === 'function') return parent.switchVM('v86'); } catch (e) {}">Use V86</a>
    <a href="/?vm=unkernel" target="_top" onclick="try { if (typeof parent.switchVM === 'function') return parent.switchVM('unkernel'); } catch (e) {}">Use unkernel</a>
    <a href="/?vm=v86&slow=true" target="_top" onclick="try { if (typeof parent.switchVM === 'function') return parent.switchVM('v86', 'gui'); } catch (e) {}">Use V86 in GUI mode</a>

What a switch does: if a machine is loaded it asks first (switching starts the other machine afresh); it keeps the
choice in the cookie `vm` (like `slow` for the GUI mode); it reloads onto the other engine's page with the book on
the same page and the machine panel open. The `href` is the fallback when the book is opened on its own: `/?vm=v86`
and `/?vm=unkernel` choose too. Every page sends you on to the chosen engine's page (a visitor who never chose
stays on V86 at `/`, with no redirect). The panels also have a "Switch to V86" / "Switch to unkernel" button.

The book's existing `/?slow=true` and `/?slow=false` links work as before for V86. With unkernel chosen they only
set V86's mode; `switchVM('v86', 'gui')` / `('v86', 'nogui')` switch to V86 as well.

## Offline

"Make this site available offline" saves the book, the pages and what the chosen machine needs (V86: its files and
the chosen mode's images, as before; unkernel: about 150 MB). It drops the other machine's saved images. To use the
other machine offline, switch first and save again, as the book already says for the GUI mode.

## Trying it locally

    python3 serve.py          (in learncode.nekoweb.org/; then http://localhost:8000/, or /?vm=unkernel)

unkernel reads its image in pieces (HTTP Range requests), as web hosts serve it, so a boot downloads a few MB.
`python3 -m http.server` can't send pieces: the page then downloads the whole image (about 130 MB) once, keeps it in
memory and boots from it. That works, only slower to start. `serve.py` is the same server with Range support (it is
left out of the offline copy).

## The system image in parts

unkernel's image (132 MiB) is in `images/` as `learncode.erofs.000` to `.005`, parts of at most 24 MiB, listed in
`images/learncode.parts.json`; the page reads them as one disk. Git (GitHub refuses files over 100 MB) and some
hosts (Cloudflare Pages: 25 MiB a file) would not take it whole. For a new image from `tools/unkernel-alpine`:

    python3 split_image.py /path/to/learncode.erofs      (writes the parts and the .json into images/)
    python3 make_offline_list.py

## unkernel's panel

- Buttons: Load Virtual Machine / Stop / Start, Fullscreen, Debug (uptime, memory, disk reads, JIT, kernel log),
  Ctrl-C, Restart, Save state / Load state (a `.bin.gz`; it loads only with this site's `unkernel.wasm` and
  image), Save terminal text, Switch to V86, Add file to VM / Get file from emulator (`/mnt/9p`).
- `js/vm.js`: its code. `js/unkernel/`: unkernel's browser SDK (npm `unkernel` 0.3.0-261130-3ef745b).
- The image's shell tools are GNU's (coreutils, findutils, grep, sed, gawk, diffutils, tar, gzip, bzip2, xz, procps),
  not BusyBox's; `tools/buildroot/build.sh` now gives the V86 images the same (`--gnu-utils`, the default).
- Browsers: unkernel needs WebAssembly JSPI: current Chrome, Edge, Firefox and Safari. The page says so when a
  browser lacks it (V86 still runs there).
- Internet in the guest is off: it needs a Wisp proxy (https://github.com/MercuryWorkshop/wisp-protocol).
  `/?wisp=wss://your.server/path` turns it on for a visitor (kept in a cookie), `WISP_URL` in `js/vm.js` for everyone.
- Hosting: with Range support (most hosts) the machine boots after a few MB of the image; without it, after the
  whole download.
