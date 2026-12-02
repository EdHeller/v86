// The guest workloads both emulators run (busybox ash on Alpine 3.24).
export const WORKLOADS = [
    ["shell loop 300k", "i=0; while [ $i -lt 300000 ]; do i=$((i+1)); done"],
    ["md5 64 MiB", "dd if=/dev/zero bs=1M count=64 2>/dev/null | md5sum >/dev/null"],
    ["sha256 32 MiB", "dd if=/dev/zero bs=1M count=32 2>/dev/null | sha256sum >/dev/null"],
    ["gzip -1 16 MiB", "dd if=/dev/urandom bs=1M count=16 2>/dev/null | gzip -1 >/dev/null"],
    ["fork+exec 500", "i=0; while [ $i -lt 500 ]; do /bin/true; i=$((i+1)); done"],
    ["seq 100k | sort -r", "seq 100000 | sort -r >/dev/null"],
    ["seq 250k | gzip | gunzip", "seq 250000 | gzip | gunzip >/dev/null"],
];
export const median = xs => { const s = [...xs].sort((a, b) => a - b); return s[s.length >> 1]; };
