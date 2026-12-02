#!/bin/sh
# setup.sh: runs as root inside unkernel's stock Alpine image (build.mjs boots it) and turns it into the
# learncode image: the console tools of ../buildroot/build.sh on Alpine 3.24 (aarch64), the user guest,
# then writes the stock tree plus these changes as a tar into $B/out/ (build.mjs makes the erofs image of it).
#
# $B (/mnt/build, a host folder) holds: rootfs/ (files laid over the image), dl/ (sources build.mjs
# fetched and checked), proxy-ca.crt (optional: a TLS-intercepting proxy's CA, trusted during the build
# only), out/ (the result).
set -eu
B=/mnt/build
OUT=$B/out
ID=${LEARNCODE_ID:-learncode-3.24-$(date -u +%Y%m%d)}
log() { echo "== $*"; }

# ── packages ──────────────────────────────────────────────────────────────────
# build.sh --no-gui (bash, nano, gcc/g++, man pages, tcc, wincc, upx, kbd, ShellCheck, the word list,
# sound) plus what --max-env adds for a console (--bash-dev, --gdb). Left out: the X11 desktop (Xorg,
# Fluxbox, xterm, XFE, Adie, mlterm, fonts, fbterm) and SDL3, as build.sh leaves SDL3 out of --no-gui
# ("nothing to draw on"; Alpine's would also bring Mesa and LLVM, 330 MB); SDL3_net and bashdb (no
# package); vim (off by default in build.sh too).
PKGS="
bash bash-completion nano less file zstd
build-base gcc g++ binutils pkgconf musl-dev linux-headers
tcc tcc-dev tcc-libs tcc-libs-static
gdb strace ltrace
mandoc mandoc-apropos man-pages docs
upx kbd shellcheck shfmt bats bats-file
coreutils sed gawk grep findutils diffutils patch time procps-ng lsof tree bc jq tmux
tar gzip bzip2 xz
curl openssl ca-certificates netcat-openbsd
alsa-utils fastfetch
"

CA=$B/proxy-ca.crt
# the first base64 line of each certificate in it: none may be left in the image's bundle
CA_LINES=
if [ -f "$CA" ]; then
	CA_LINES=$(awk '/BEGIN CERTIFICATE/ { getline; print }' "$CA")
	cat "$CA" >> /etc/ssl/certs/ca-certificates.crt
fi

# community (the stock image keeps it in /etc/kw-apk-lazy, read on demand): this image installs from it,
# so it stays on, or apk would not find what /etc/apk/world names
if [ -f /etc/kw-apk-lazy ]; then
	grep -qxF -f /etc/kw-apk-lazy /etc/apk/repositories || cat /etc/kw-apk-lazy >> /etc/apk/repositories
	rm -f /etc/kw-apk-lazy
fi
log "apk update"
apk update -q
apk add -q --no-cache ca-certificates
if [ -f "$CA" ]; then
	# the bundle is made again by every ca-certificates trigger: keep the CA in it until the end
	cp "$CA" /usr/local/share/ca-certificates/zz-build-proxy.crt
	update-ca-certificates >/dev/null 2>&1
fi
log "apk add"
# shellcheck disable=SC2086
apk add -q --no-cache $PKGS

# ── TinyCC's Windows cross compilers (wincc), as build.sh builds them ─────────
log "wincc"
rm -rf /tmp/tcc && mkdir /tmp/tcc
tar -xjf "$B"/dl/tcc_*.orig.tar.bz2 -C /tmp/tcc      # the files at the top: no folder of their own
cd /tmp/tcc
# 2020 code: gcc 15 defaults to C23
./configure --prefix=/usr --cc=gcc --extra-cflags="-O2 -std=gnu11 -Wno-error" >/dev/null
make -s cross-i386-win32 cross-x86_64-win32 >/dev/null
TCCDIR=/usr/lib/tcc
install -m 0755 i386-win32-tcc x86_64-win32-tcc /usr/bin/
ln -sf x86_64-win32-tcc /usr/bin/wincc
mkdir -p $TCCDIR/win32/lib $TCCDIR/win32/include
cp win32/lib/*.def i386-win32-libtcc1.a x86_64-win32-libtcc1.a $TCCDIR/win32/lib/
cp -r win32/include/. $TCCDIR/win32/include/
cp include/*.h tcclib.h $TCCDIR/win32/include/
cp -r win32/examples $TCCDIR/win32/
cd / && rm -rf /tmp/tcc

# ── /usr/share/dict/words: Debian's wamerican, as build.sh installs it ────────
log "words"
rm -rf /tmp/w && mkdir /tmp/w && cd /tmp/w
ar x "$B"/dl/wamerican_*_all.deb
zstd -dc data.tar.zst | tar -xf - ./usr/share/dict/american-english
install -D -m 0644 usr/share/dict/american-english /usr/share/dict/american-english
ln -sf american-english /usr/share/dict/words
cd / && rm -rf /tmp/w

# ── the user guest (build.sh's DEFAULT_USER): the stock image's user, renamed ─
log "user guest"
# Alpine's own guest account (uid 405, /sbin/nologin, no home) goes first: the name is the learner's here
sed -i '/^guest:/d' /etc/passwd /etc/shadow
sed -i -E 's/([:,])guest(,|$)/\1\2/g; s/,$//; s/:,/:/' /etc/group
sed -i 's#^user:x:1000:1000::/home/user:/bin/sh$#guest:x:1000:1000::/home/guest:/bin/bash#' /etc/passwd
[ "$(grep -c '^guest:' /etc/passwd)" = 1 ]
grep -q '^guest:x:1000:1000::/home/guest:/bin/bash$' /etc/passwd
sed -i 's/^user:/guest:/' /etc/shadow /etc/group
sed -i -E 's/([:,])user(,|$)/\1guest\2/g' /etc/group
[ ! -f /etc/subuid ] || sed -i 's/^user:/guest:/' /etc/subuid /etc/subgid
mv /home/user /home/guest
rm -f /home/guest/README                       # unkernel's own; readme.txt (rootfs/) replaces it
sed -i 's/ user$/ guest/' /etc/doas.d/kw-user.conf
printf 'guest:guest\nroot:root\n' | chpasswd     # build.sh: the user's password is its name, root's "root"

# ── files: profile, prompt, inputrc, readme.txt, helpers ──────────────────────
log "files"
cp -a "$B/rootfs/." /
chown -R 0:0 /etc/profile.d /etc/inputrc /etc/motd /usr/local/bin
chmod 0755 /usr/local/bin/beep /usr/local/bin/loadkeys /usr/local/bin/neofetch
for h in /root /home/guest; do cp /etc/skel-learncode/.bashrc /etc/skel-learncode/.bash_profile "$h/"; done
rm -rf /etc/skel-learncode
chown -R 1000:1000 /home/guest
chmod 700 /home/guest
mkdir -p /mnt/9p
echo learncode > /usr/lib/kw-distro              # its own changes on a data disk, apart from Alpine's
echo "$ID" > /usr/lib/kw-image

# ── checks ────────────────────────────────────────────────────────────────────
log "checks"
for c in bash nano gcc g++ tcc wincc i386-win32-tcc upx man apropos shellcheck shfmt bats gdb strace ltrace \
	jq tree bc tmux lsof curl nc file less fastfetch aplay; do
	command -v "$c" >/dev/null || { echo "missing: $c" >&2; exit 1; }
done
# GNU coreutils and the other GNU tools, not BusyBox's applets (the first in PATH, as a shell finds them)
for c in ls cp mv rm cat sort date stat head tail wc tr cut uniq tee du df env sleep tar gzip gunzip zcat bzip2 xz \
	grep sed awk find xargs diff ps top free; do
	case "$(readlink -f "$(command -v "$c")")" in
	*/busybox|'') echo "BusyBox's or missing: $c" >&2; exit 1 ;;
	esac
done
[ "$(wc -l < /usr/share/dict/words)" -gt 100000 ] && grep -qx hello /usr/share/dict/words
printf '#include <stdio.h>\nint main(void){puts("hi");return 0;}\n' > /tmp/t.c
gcc /tmp/t.c -o /tmp/t && [ "$(/tmp/t)" = hi ]
[ "$(tcc -run /tmp/t.c)" = hi ]
wincc /tmp/t.c -o /tmp/t.exe && file /tmp/t.exe | grep -q 'PE32+'
i386-win32-tcc /tmp/t.c -o /tmp/t32.exe && file /tmp/t32.exe | grep -q 'PE32 '
rm -f /tmp/t /tmp/t.c /tmp/t.exe /tmp/t32.exe

# ── clean up: the build's CA out, caches ──────────────────────────────────────
rm -f /usr/local/share/ca-certificates/zz-build-proxy.crt
update-ca-certificates >/dev/null 2>&1
for l in $CA_LINES; do
	if grep -qF "$l" /etc/ssl/certs/ca-certificates.crt; then
		echo "the build's proxy CA is still in the CA bundle" >&2; exit 1
	fi
done
rm -rf /var/cache/apk/* /root/.ash_history /root/.cache /root/.wget-hsts

# ── pack: the stock tree with this boot's changes (its overlay's upper layer), without unkernel's
# own layer (the base lays it over the image at every boot), as a tar for build.mjs, which makes the erofs
# image on the host (Alpine's mkfs.erofs has no zstd, the compression unkernel's kernel reads) ──────────
log "pack"
# docs that are not man pages (info, HTML, READMEs): the Buildroot images have none either
rm -rf /usr/share/info /usr/share/doc /usr/share/gtk-doc
L=/run/kw-lower/kw
mkdir -p /mnt/merged "$OUT"
mount -t overlay overlay -o ro,lowerdir=$L/tmp/upper:$L/distro /mnt/merged
[ "$(cat /mnt/merged/usr/lib/kw-distro)" = learncode ] && [ ! -e /mnt/merged/usr/lib/kw/rc ]
du -sh /mnt/merged 2>/dev/null | sed 's/^/tree: /'
du -xsm /mnt/merged/usr/* /mnt/merged/usr/lib/* /mnt/merged/usr/libexec/* /mnt/merged/usr/share/* 2>/dev/null |
	sort -rn | head -12 | sed 's#/mnt/merged##; s/^/  MB /'
rm -f "$OUT/tree.tar"
(cd /mnt/merged && tar -cf "$OUT/tree.tar.tmp" --numeric-owner .)
umount /mnt/merged
mv "$OUT/tree.tar.tmp" "$OUT/tree.tar"
echo "$ID" > "$OUT/learncode.id"
ls -l "$OUT/tree.tar"
log "done"
