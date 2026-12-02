#!/usr/bin/env python3
"""Splits unkernel's system image into parts the site serves, and writes their list.

    python3 split_image.py [learncode.erofs] [--mib 24]

Reads the image (default: images/learncode.erofs), writes images/learncode.erofs.000, .001, ... of at most
24 MiB each and images/learncode.parts.json (the parts, their sizes and the image's SHA-256), which
js/vm.js reads to put the image together. Upload the parts and the .json; the whole image itself is not
needed on the server (or in git: GitHub refuses files over 100 MB, and some hosts have lower limits, which
24 MiB parts stay under). Run make_offline_list.py afterwards.
"""
import glob
import hashlib
import json
import os
import sys

ROOT = os.path.dirname(os.path.abspath(__file__))
args = sys.argv[1:]
mib = 24
if "--mib" in args:
    i = args.index("--mib")
    mib = int(args[i + 1])
    del args[i:i + 2]
src = args[0] if args else os.path.join(ROOT, "images", "learncode.erofs")
part_size = mib * 1048576
out_dir = os.path.join(ROOT, "images")

for old in glob.glob(os.path.join(out_dir, "learncode.erofs.[0-9][0-9][0-9]")):
    os.remove(old)

parts = []
sha = hashlib.sha256()
total = 0
with open(src, "rb") as f:
    while True:
        chunk = f.read(part_size)
        if not chunk:
            break
        name = f"learncode.erofs.{len(parts):03d}"
        with open(os.path.join(out_dir, name), "wb") as out:
            out.write(chunk)
        sha.update(chunk)
        total += len(chunk)
        parts.append({"url": "/images/" + name, "size": len(chunk)})

manifest = {"size": total, "sha256": sha.hexdigest(), "parts": parts}
with open(os.path.join(out_dir, "learncode.parts.json"), "w") as f:
    json.dump(manifest, f, indent=1)
    f.write("\n")
print(f"{src}: {total / 1048576:.1f} MiB in {len(parts)} parts of at most {mib} MiB; images/learncode.parts.json written")
