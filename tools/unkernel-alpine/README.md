# learncode.erofs: Alpine Linux for unkernel with the Buildroot images' tools

`build.mjs` makes `learncode.erofs`, the system image the unkernel version of the learncode site boots: Alpine Linux
3.24 (aarch64) for [unkernel](https://github.com/pithings/unkernel) with the console tools of `../buildroot/build.sh`.
It boots unkernel's own Alpine image in Node and runs `setup.sh` in it (packages, the user, the files in `rootfs/`),
which hands the stock tree plus those changes back as a tar; `mkfs.erofs` on the host packs it (label `kwroot`, zstd,
128 KiB clusters, as unkernel's `guest/lib/image.sh` does).

    npm install unkernel                       # here (node_modules is ignored), or set UK_DIST to the package's dist/
    node build.mjs [--out DIR] [--ca proxy-ca.pem] [--mem 4096] [--mkfs /path/to/mkfs.erofs]

Needs erofs-utils 1.8 or later built with zstd (`mkfs.erofs --version` lists the compressors; unkernel's kernel does
not read lz4 images, and Alpine's build has no zstd), e.g. Debian's 1.9.4 source with
`./autogen.sh && ./configure --with-libzstd --disable-fuse && make`; Node 24 or later (JSPI); and a network: Alpine's
mirror, and archive.ubuntu.com for the two pinned sources (`downloads/`, checked by SHA-256). The guest reaches the
network through this host's sockets; behind a TLS-intercepting proxy pass its CA certificates with `--ca` (only
those, not a bundle with public roots: they are trusted inside the guest during the build only, and the build checks
they are gone from the image). About 25 minutes on a 4-core host. Output: `DIR/learncode.erofs` and `learncode.id`.

Boot it: `npx unkernel --distro out/learncode.erofs --user guest`, or on a page
`createKernel({ distro: "/images/learncode.erofs", cmdline: "console=hvc0 rdinit=/init kw.user=guest" })`.

## What is in it

From `build.sh --no-gui` (its defaults): bash, nano, gcc/g++ with binutils, pkgconf and the C/C++ headers, man pages
(mandoc, man-pages, the packages' own pages through Alpine's `docs`), tcc, wincc (TinyCC's Windows cross compilers
`x86_64-win32-tcc` and `i386-win32-tcc`, built from the same source as build.sh), upx, kbd, ShellCheck,
`/usr/share/dict/words` (Debian's wamerican, the same file), alsa-utils, less, file, curl, openssl.

The GNU tools in place of BusyBox's applets, as build.sh's `--gnu-utils` (its default): coreutils, findutils, grep,
sed, gawk, diffutils, tar, gzip, bzip2, xz and procps (setup.sh checks that each command a shell finds is the real
one; BusyBox stays for the rest: vi, more, which, mount...).

From `--max-env`, for a console: the `--bash-dev` kit (bash-completion, strace, ltrace, shfmt, bats, jq, tree, bc,
netcat, lsof, time, patch, tmux and `newscript`), gdb.

The environment: the user `guest` (password `guest`, shell bash, home `/home/guest` with `readme.txt`, sudo without
a password), root's password `root`, build.sh's prompt (`user@host:dir$`, with a failed command's status), inputrc,
EDITOR=nano, LANG=C.UTF-8, `beep on|off`, `neofetch` (fastfetch). `/mnt/9p` is where the page mounts its file share.

Not in it: the desktop images' X11 parts (Xorg, Fluxbox, xterm, XFE, Adie, mlterm, fonts, fbterm), which unkernel's
console does not need; SDL3, which build.sh leaves out of `--no-gui` images too ("nothing to draw on"; Alpine's
`sdl3-dev` would also bring Mesa, LLVM and a static libSDL3.a: 330 MB of the tree); SDL3_net and bashdb (no Alpine
package); vim (off in build.sh too). `apk add sdl3-dev` adds SDL3 in a running machine that has a network.
`loadkeys` explains that the browser's terminal already uses the computer's keyboard layout.

## Notes

- Alpine has a system account `guest` (uid 405, `/sbin/nologin`); setup.sh removes it before the image's user
  (uid 1000, unkernel's `user`) takes the name.
- `/usr/lib/kw-distro` is `learncode`, so a persistent data disk keeps this image's changes apart from Alpine's.
- No boot-order hint (unkernel's distro header): the SDK reads the image in 256 KiB pieces with 4 MiB read-ahead.
