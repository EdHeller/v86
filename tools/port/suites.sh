#!/bin/bash
# the port's checks: tests/x64, nasm --force-jit, the API tests that have their images here
cd "$(dirname "$0")/../.."
timeout 1500 node tests/x64/run.js 2>&1 | grep -v "^ok" | tail -4
timeout 2400 node tests/nasm/run.js --force-jit 2>&1 | grep -v "Worker killed" | tail -1
for t in state state-pending-read serial reboot reset floppy 2g-mem cdrom-insert-eject iso9660 clean-shutdown parallel; do
  echo "== $t: $(timeout 900 node tests/api/$t.js 2>&1 | grep -v '^\s*at ' | tail -2 | tr '\n' ' ' | cut -c1-160)"
done
for t in vmware sb16; do
  echo "== devices/$t: $(timeout 300 node tests/devices/$t.js 2>&1 | tail -1 | cut -c1-160)"
done
# VGA: modes 13h, 04h, 12h, 0Dh, 06h, VBE 0x101 drawn against the JavaScript reference (tools/profile --check-draw)
S=${PORT_OUT:-build/port}; mkdir -p $S
nasm -f bin -o $S/vgam.bin tests/devices/vga_modes.asm && python3 -c "
d=open('$S/vgam.bin','rb').read(); open('$S/vgam.img','wb').write(d+b'\0'*(1474560-len(d)))"
timeout 600 node tools/profile/profile.mjs --wasm new=build/v86-debug.wasm --fda $S/vgam.img --memory 32 --mark A=A --mark B=B --mark C=C --mark D=D --mark E=E --mark F=F --mark G=G --check-draw --frames --no-profile --runs 1 --timeout 300 >/dev/null 2>&1
echo "== vga modes: $(node -e 'const r=JSON.parse(require("fs").readFileSync("build/profile/report.json")); const run=Object.values(r.builds)[0].runs[0]; console.log(run.marks.map(m => m.name + " " + m.draw + " " + m.vga).join("; "))')"
