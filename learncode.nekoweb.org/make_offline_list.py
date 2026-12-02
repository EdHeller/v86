#!/usr/bin/env python3
"""Writes offline-files.json: every file the site needs offline, with sizes.

Run it from the site folder every time you change files (for example after
rebuilding the book, whose file names change, or an image):

    python3 make_offline_list.py

The site runs one of two virtual machines (js/vm-select.js): V86 (the default) or unkernel.
Files only one of them needs carry "engine"; v86's disk images also "mode"
(gui or nogui). offline.js saves the shared files plus those of the engine
(and v86 mode) the visitor has chosen.
"""
import json
import os

ROOT = os.path.dirname(os.path.abspath(__file__))

# Files and folders never offered for offline use (paths from the site root)
SKIP = {
    "offline-files.json", "make_offline_list.py", "slow_server.py", "serve.py", "split_image.py",
    "sw.js",                       # the service worker is never cached by itself
    "v64.wasm", "v64-fallback.wasm",  # 64-bit core: index.html boots the 32-bit one
    "js/coi-serviceworker.js", "js/coi-serviceworker.min.js",
    "images",                      # the images are listed below instead
}

# Which engine a file belongs to (paths from the site root; a folder takes everything in it)
ENGINE_FILES = {
    "unkernel": ["js/unkernel/", "js/vm.js", "css/vm-unkernel.css"],
    "v86": ["v86.wasm", "v86-fallback.wasm", "bios/", "js/libv86.js", "js/v86-grapheme-terminal.js",
            "css/v86.css", "css/vm.css"],
}

def engine_of(rel):
    for engine, paths in ENGINE_FILES.items():
        if any(rel == p or (p.endswith("/") and rel.startswith(p)) for p in paths):
            return engine
    return None

# The disk images: (engine, v86 mode, size). The size is only used when the file isn't in this folder.
# V86's rootfs files end in .zst: v86 unpacks them itself (index.html gives their unpacked size).
IMAGES = {
    "/images/v86-max-env-release-bzImage":           ("v86", "gui", 4669952),
    "/images/v86-max-env-release-rootfs.cpio.zst":   ("v86", "gui", 80823067),
    "/images/v86-nogui-bzImage":                     ("v86", "nogui", 4039168),
    "/images/v86-nogui-rootfs.cpio.zst":             ("v86", "nogui", 48058655),
}
# V86's saved states (index.html's config.state): listed only when the file is in this folder, so offline.js
# doesn't try to save one the server doesn't have
STATES = {
    "/images/v86-max-env-release-state.zst": "gui",
    "/images/v86-nogui-state.zst":           "nogui",
}

files = []
for dirpath, dirnames, filenames in os.walk(ROOT):
    rel_dir = os.path.relpath(dirpath, ROOT).replace(os.sep, "/")
    rel_dir = "" if rel_dir == "." else rel_dir + "/"
    dirnames[:] = sorted(d for d in dirnames
                         if not d.startswith(".") and rel_dir + d not in SKIP)
    for name in sorted(filenames):
        rel = rel_dir + name
        if name.startswith(".") or rel in SKIP:
            continue
        entry = {"url": "/" + rel, "size": os.path.getsize(os.path.join(dirpath, name))}
        engine = engine_of(rel)
        if engine:
            entry["engine"] = engine
        files.append(entry)

# The page is opened as "/", not "/index.html"
index = next(f for f in files if f["url"] == "/index.html")
files.insert(0, {"url": "/", "size": index["size"]})

for url, (engine, mode, size) in IMAGES.items():
    path = os.path.join(ROOT, url.lstrip("/"))
    if os.path.exists(path):
        size = os.path.getsize(path)
    elif not size:
        print(f"{url}: not in this folder, not listed")
        continue
    entry = {"url": url, "engine": engine, "size": size}
    if mode:
        entry["mode"] = mode
    files.append(entry)
# unkernel's system image: the parts images/learncode.parts.json lists (split_image.py), and the list itself
parts_json = os.path.join(ROOT, "images", "learncode.parts.json")
if os.path.exists(parts_json):
    manifest = json.load(open(parts_json))
    files.append({"url": "/images/learncode.parts.json", "engine": "unkernel", "size": os.path.getsize(parts_json)})
    for part in manifest["parts"]:
        files.append({"url": part["url"], "engine": "unkernel", "size": part["size"]})
else:
    print("/images/learncode.parts.json: not in this folder (run split_image.py), unkernel's image not listed")
for url, mode in STATES.items():
    path = os.path.join(ROOT, url.lstrip("/"))
    if os.path.exists(path):
        files.append({"url": url, "engine": "v86", "mode": mode, "size": os.path.getsize(path)})
    else:
        print(f"{url}: not in this folder, not listed")

with open(os.path.join(ROOT, "offline-files.json"), "w") as f:
    json.dump(files, f, indent=1)

for engine, mode in (("unkernel", None), ("v86", "nogui"), ("v86", "gui")):
    total = sum(f["size"] for f in files
                if f.get("engine", engine) == engine and f.get("mode", mode) == mode)
    print(f"offline-files.json: {engine}{' ' + mode if mode else ''} saves {total / 1048576:.1f} MB")
