#!/bin/bash
cd "$(dirname "$0")/../.."
S=${PORT_OUT:-build/port}; mkdir -p $S
make build/v86.wasm build/v86-debug.wasm build/v64.wasm build/v64-debug.wasm build/v64-parallel-debug.wasm build/libv86.mjs build/libv86.js build/frontend/v86_front.js build/v86_all.js build/xterm.js 2>&1 | grep -E "^error|ERROR" ; echo "builds done"
node tools/profile/profile.mjs --bzimage images/buildroot-bzimage68.bin --cmdline "console=ttyS0 tsc=reliable mitigations=off random.trust_cpu=on" --mark shell="~%" --runs 1 --no-profile --timeout 300 >/dev/null 2>&1; grep "run  1" build/profile/report.txt
for t in serial_boot vga_boot vga_modes page disks net net_relay state virtio fs9p main_page virtio_input sb16 balloon virtio_snd multiboot acpi async_disk wisp disk_change parts_disk js_state js_state_virtio fs9p_base js_state_9p arch_state fs9p_kernel profiles; do
  timeout 600 node --no-concurrent-sparkplug tests/frontend/$t.mjs > $S/out_$t.txt 2>&1; echo "$t: exit $? $(tail -1 $S/out_$t.txt | cut -c1-120)"
done
RELAY=1 timeout 600 node --no-concurrent-sparkplug tests/frontend/page.mjs > $S/out_x.txt 2>&1; echo "page RELAY: exit $?"
NET_DEVICE=virtio timeout 600 node --no-concurrent-sparkplug tests/frontend/net.mjs > $S/out_x.txt 2>&1; echo "net virtio: exit $?"
KIND=keyboard timeout 600 node --no-concurrent-sparkplug tests/frontend/virtio_input.mjs > $S/out_x.txt 2>&1; echo "virtio_input keyboard: exit $?"
JIT=0 timeout 600 node --no-concurrent-sparkplug tests/frontend/balloon.mjs > $S/out_x.txt 2>&1; echo "balloon JIT=0: exit $?"
# the built page (index.html, build/v86_all.js) on both engines
PAGE=index.html timeout 900 node --no-concurrent-sparkplug tests/frontend/profiles.mjs > $S/out_x.txt 2>&1; echo "profiles index.html: exit $? $(tail -1 $S/out_x.txt | cut -c1-120)"
for v in "" "PAGE=index.html" "PAGE=index.html ENGINE=js"; do env $v timeout 300 node --no-concurrent-sparkplug tests/frontend/serial_xterm.mjs > $S/out_x.txt 2>&1; echo "serial_xterm $v: exit $? $(tail -1 $S/out_x.txt | cut -c1-100)"; done
PAGE=index.html ENGINE=js timeout 900 node --no-concurrent-sparkplug tests/frontend/profiles.mjs > $S/out_x.txt 2>&1; echo "profiles index.html engine=js: exit $? $(tail -1 $S/out_x.txt | cut -c1-120)"
# whole systems that were fixed on this branch (images from images/upstream/ or i.copy.sh)
NODE_USE_ENV_PROXY=1 timeout 1200 node tests/frontend/os_boot.mjs > $S/out_x.txt 2>&1; echo "os_boot: exit $? $(tail -1 $S/out_x.txt | cut -c1-100) $(grep -m3 '^FAIL' $S/out_x.txt | tr '\n' ' ')"
# the WebGPU screen against the CPU's, mode by mode (src/frontend/src/gpu.rs)
timeout 600 node tests/frontend/webgpu.mjs > $S/out_x.txt 2>&1; echo "webgpu: exit $? $(tail -1 $S/out_x.txt | cut -c1-100)"
# the site on an Android phone (touch, the phone keyboard)
NODE_USE_ENV_PROXY=1 timeout 600 node tests/frontend/android.mjs > $S/out_x.txt 2>&1; echo "android: exit $? $(tail -1 $S/out_x.txt | cut -c1-100)"
bash tools/port/suites.sh 2>&1
echo ROUND DONE
