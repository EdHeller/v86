#!/usr/bin/env python3
"""Writes offline-files.json: every file the site needs offline, with sizes.

Run it from the site folder every time you change files (for example after
rebuilding the book, whose file names change):

    python3 make_offline_list.py
"""
import json
import os

ROOT = os.path.dirname(os.path.abspath(__file__))

# Files and folders never offered for offline use (paths from the site root)
SKIP = {
    "offline-files.json", "make_offline_list.py", "slow_server.py",
    "sw.js",                       # the service worker is never cached by itself
    "v64.wasm", "v64-fallback.wasm",  # 64-bit core: index.html boots the 32-bit one
    "js/coi-serviceworker.js", "js/coi-serviceworker.min.js",
    "images",                      # the images are listed below instead
}

# The disk images, by mode. offline.js saves only the mode the user has chosen
# (the "slow" cookie): "gui" when slow=true, "nogui" otherwise.
# Sizes (of the files as downloaded) are only used when the file isn't in this folder.
# The rootfs files end in .zst: v86 unpacks them itself (index.html gives their unpacked size).
IMAGES = {
    "/images/v86-max-env-release-bzImage":           ("gui",   4669952),
    "/images/v86-max-env-release-rootfs.cpio.zst":   ("gui",   80823067),
    "/images/v86-nogui-bzImage":                     ("nogui", 4039168),
    "/images/v86-nogui-rootfs.cpio.zst":             ("nogui", 48058655),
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
        files.append({"url": "/" + rel, "size": os.path.getsize(os.path.join(dirpath, name))})

# The page is opened as "/", not "/index.html"
index = next(f for f in files if f["url"] == "/index.html")
files.insert(0, {"url": "/", "size": index["size"]})

for url, (mode, size) in IMAGES.items():
    path = os.path.join(ROOT, url.lstrip("/"))
    files.append({"url": url, "mode": mode,
                  "size": os.path.getsize(path) if os.path.exists(path) else size})

# Saved states (index.html's config.state): listed only when the file is in this folder, so
# offline.js doesn't try to save one the server doesn't have. With a state, a mode starts
# from it and doesn't need its bzImage and rootfs, but they stay listed as the fallback.
STATES = {
    "/images/v86-max-env-release-state.zst": "gui",
    "/images/v86-nogui-state.zst":           "nogui",
}
for url, mode in STATES.items():
    path = os.path.join(ROOT, url.lstrip("/"))
    if os.path.exists(path):
        files.append({"url": url, "mode": mode, "size": os.path.getsize(path)})
    else:
        print(f"{url}: not in this folder, not listed")

with open(os.path.join(ROOT, "offline-files.json"), "w") as f:
    json.dump(files, f, indent=1)

for mode in ("nogui", "gui"):
    total = sum(f["size"] for f in files if f.get("mode", mode) == mode)
    print(f"offline-files.json: {mode} mode saves {total / 1048576:.1f} MB")
