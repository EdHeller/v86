# learncode.nekoweb.org: the V86 version

The site as it was before unkernel: the book and its virtual machine panel on [V86](https://github.com/copy/v86),
32-bit `v86.wasm` with `js/libv86.js`. Upload the folder `learncode.nekoweb.org/`.

The disk images are not in this branch, as before: `images/v86-nogui-bzImage`, `images/v86-nogui-rootfs.cpio.zst`
(no-GUI mode) and `images/v86-max-env-release-bzImage`, `images/v86-max-env-release-rootfs.cpio.zst` (GUI mode),
built with `tools/buildroot/build.sh` on branch `Vibe-Claude-rust` (`--no-gui`, `--max-env --release`).

Branch `learncode-v86-unkernel` is this site with a second virtual machine, unkernel, that the book can switch to.
