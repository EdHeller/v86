CLOSURE_DIR=closure-compiler
CLOSURE=$(CLOSURE_DIR)/compiler.jar
NASM_TEST_DIR=./tests/nasm

INSTRUCTION_TABLES=src/rust/gen/jit.rs src/rust/gen/jit0f.rs \
		   src/rust/gen/interpreter.rs src/rust/gen/interpreter0f.rs \
		   src/rust/gen/interpreter64.rs src/rust/gen/interpreter0f64.rs \
		   src/rust/gen/analyzer.rs src/rust/gen/analyzer0f.rs \
		   src/rust/gen/decoded.rs \

# Only the dependencies common to both generate_{jit,interpreter}.js
GEN_DEPENDENCIES=$(filter-out gen/generate_interpreter.js gen/generate_jit.js gen/generate_analyzer.js, $(wildcard gen/*.js))
JIT_DEPENDENCIES=$(GEN_DEPENDENCIES) gen/generate_jit.js
INTERPRETER_DEPENDENCIES=$(GEN_DEPENDENCIES) gen/generate_interpreter.js
ANALYZER_DEPENDENCIES=$(GEN_DEPENDENCIES) gen/generate_analyzer.js

STRIP_DEBUG_FLAG=
ifeq ($(STRIP_DEBUG),true)
STRIP_DEBUG_FLAG=--v86-strip-debug
endif

WASM_OPT ?= false

default: build/v86-debug.wasm
all: build/v86_all.js build/libv86.js build/libv86.mjs build/v86.wasm build/v64.wasm
all-debug: build/libv86-debug.js build/libv86-debug.mjs build/v86-debug.wasm
browser: build/v86_all.js

# Used for nodejs builds and in order to profile code.
# `debug` gives identifiers a readable name, make sure it doesn't have any side effects.
CLOSURE_READABLE=--formatting PRETTY_PRINT --debug

CLOSURE_SOURCE_MAP=\
		--source_map_format V3\
		--create_source_map '%outname%.map'

CLOSURE_FLAGS=\
		--generate_exports\
		--externs src/externs.js\
		--warning_level VERBOSE\
		--jscomp_error accessControls\
		--jscomp_error checkRegExp\
		--jscomp_error checkTypes\
		--jscomp_error checkVars\
		--jscomp_error conformanceViolations\
		--jscomp_error const\
		--jscomp_error constantProperty\
		--jscomp_error deprecated\
		--jscomp_error deprecatedAnnotations\
		--jscomp_error duplicateMessage\
		--jscomp_error es5Strict\
		--jscomp_error externsValidation\
		--jscomp_error globalThis\
		--jscomp_error invalidCasts\
		--jscomp_error misplacedTypeAnnotation\
		--jscomp_error missingProperties\
		--jscomp_error missingReturn\
		--jscomp_error msgDescriptions\
		--jscomp_error nonStandardJsDocs\
		--jscomp_error suspiciousCode\
		--jscomp_error strictModuleDepCheck\
		--jscomp_error typeInvalidation\
		--jscomp_error undefinedVars\
		--jscomp_error unknownDefines\
		--jscomp_error visibility\
		--use_types_for_optimization\
		--assume_function_wrapper\
		--summary_detail_level 3\
		--language_in ECMASCRIPT_2020\
		--language_out ECMASCRIPT_2020

CARGO_FLAGS_SAFE=\
		--target wasm32-unknown-unknown \
		-- \
		-C linker=tools/rust-lld-wrapper \
		-C link-args="--import-table --global-base=4096 $(STRIP_DEBUG_FLAG)" \
		-C link-args="build/softfloat.o" \
		-C link-args="build/zstddeclib.o" \
		--verbose

CARGO_FLAGS=$(CARGO_FLAGS_SAFE) -C target-feature=+bulk-memory -C target-feature=+multivalue -C target-feature=+simd128

# Host-parallel build (docs/parallel.md): atomics in v86's own code (the prebuilt std stays single-threaded, each vCPU worker
# has a private relocated copy of it), the memory imported and later marked shared by tools/parallel_wasm.mjs. Linked at 32 KiB
# (the later --global-base wins): below it are the CPU state blocks of the machine and of up to 7 vCPU workers (src/parallel/relocate.js).
CARGO_FLAGS_PARALLEL=$(CARGO_FLAGS) -C target-feature=+atomics \
		-C link-args="--import-memory --export-memory --emit-relocs --no-check-features --max-memory=4294967296 --global-base=32768 --export=__heap_base --export=__data_end"

CORE_FILES=cjs.js const.js io.js main.js lib.js buffer.js ide.js pci.js floppy.js \
	   dma.js pit.js vga.js ps2.js rtc.js uart.js parallel.js vmware.js \
	   acpi.js iso9660.js \
	   state.js ne2k.js sb16.js virtio.js virtio_devices.js virtio_console.js virtio_net.js virtio_balloon.js virtio_rng.js virtio_blk.js virtio_snd.js virtio_input.js display.js graphics_adapter.js platform.js acpi_tables.js q35.js device_machine.js device_plugin.js usb/usb.js usb/usb_device.js usb/hid_tablet.js usb/mass_storage.js usb/uhci.js usb/ehci.js usb/xhci.js usb/machine.js usb/plugin.js audio_devices/machine.js audio_devices/hd_audio/controller.js audio_devices/hd_audio/plugin.js \
	   bus.js log.js cpu.js \
	   elf.js parallel/relocate.js parallel/control.js parallel/machine.js
LIB_FILES=9p.js filesystem.js marshall.js
BROWSER_FILES=screen.js keyboard.js mouse.js speaker.js serial.js \
	      network.js starter.js worker_bus.js dummy_screen.js ansi_screen.js \
	      inbrowser_network.js fake_network.js wisp_network.js fetch_network.js \
          print_stats.js filestorage.js modem.js architectures.js rust_v86.js

RUST_FILES=$(shell find src/rust/ -name '*.rs') \
	   src/rust/gen/interpreter.rs src/rust/gen/interpreter0f.rs \
	   src/rust/gen/interpreter64.rs src/rust/gen/interpreter0f64.rs \
	   src/rust/gen/jit.rs src/rust/gen/jit0f.rs \
	   src/rust/gen/analyzer.rs src/rust/gen/analyzer0f.rs \
	   src/rust/gen/decoded.rs

GRAPHICS_ADAPTER_COMMON=src/cjs.js src/const.js src/lib.js src/log.js src/bus.js src/display.js \
	src/device_machine.js src/graphics_adapters/machine.js src/graphics_adapters/renderer_protocol.js
SVGA=src/graphics_adapters/vmware_svga
GRAPHICS_ADAPTER_PLUGINS=build/v86-bochs-vga.js build/v86-vmware-svga.js build/v86-virtio-gpu.js
graphics-adapters: $(GRAPHICS_ADAPTER_PLUGINS)

# the TPM 2.0 plugin (tpm option; libtpms itself is bios/libtpms.wasm)
build/v86-tpm.js: $(CLOSURE) src/tpm/*.js src/device_machine.js
	mkdir -p build
	java -jar $(CLOSURE) --js_output_file $@ --define=DEBUG=false $(CLOSURE_FLAGS) \
		--compilation_level SIMPLE --jscomp_off=missingProperties \
		--output_wrapper ';(function(){%output%}).call(this);' \
		--js src/cjs.js src/device_machine.js src/tpm/libtpms.js src/tpm/crb.js src/tpm/store.js src/tpm/plugin.js

# the optional WebGPU renderer of vmware_svga's 3D (build/glbridge/libv86-webgpu.js)
glbridge:
	node tools/build_glbridge.mjs

build/v86-bochs-vga.js: $(CLOSURE) src/*.js src/graphics_adapters/*.js src/graphics_adapters/bochs_vga/*.js
	mkdir -p build
	java -jar $(CLOSURE) --js_output_file $@ --define=DEBUG=false $(CLOSURE_FLAGS) \
		--compilation_level SIMPLE --jscomp_off=missingProperties \
		--output_wrapper ';(function(){%output%}).call(this);' \
		--js $(GRAPHICS_ADAPTER_COMMON) --js src/graphics_adapters/bochs_vga/plugin.js

build/v86-vmware-svga.js: $(CLOSURE) src/*.js src/graphics_adapters/*.js src/graphics_adapters/vmware_svga/*.js
	mkdir -p build
	java -jar $(CLOSURE) --js_output_file $@ --define=DEBUG=false $(CLOSURE_FLAGS) \
		--compilation_level SIMPLE --jscomp_off=missingProperties \
		--output_wrapper ';(function(){%output%}).call(this);' \
		--js $(GRAPHICS_ADAPTER_COMMON) --js $(SVGA)/svga_constants.js \
		--js $(SVGA)/svga_gmr.js --js $(SVGA)/svga_screens.js \
		--js $(SVGA)/svga_cursor.js --js $(SVGA)/svga_video.js --js $(SVGA)/svga_gb.js \
		--js $(SVGA)/svga_formats.js --js $(SVGA)/svga_dx_formats.js \
		--js $(SVGA)/svga3d_d9wg.js --js $(SVGA)/svga3d_tables.js \
		--js $(SVGA)/svga3d_dx.js --js $(SVGA)/svga3d.js \
		--js $(SVGA)/svga_device.js --js $(SVGA)/plugin.js

build/v86-virtio-gpu.js: $(CLOSURE) src/*.js src/graphics_adapters/*.js src/graphics_adapters/virtio_gpu/*.js src/graphics_adapters/vmware_svga/*.js
	mkdir -p build
	java -jar $(CLOSURE) --js_output_file $@ --define=DEBUG=false $(CLOSURE_FLAGS) \
		--compilation_level SIMPLE --jscomp_off=missingProperties \
		--output_wrapper ';(function(){%output%}).call(this);' \
		--js $(GRAPHICS_ADAPTER_COMMON) --js src/graphics_adapters/vmware_svga/svga_cursor.js \
		--js src/graphics_adapters/vmware_svga/svga_constants.js --js src/graphics_adapters/vmware_svga/svga_dx_formats.js \
		--js src/graphics_adapters/virtio_gpu/edid.js --js src/graphics_adapters/virtio_gpu/virgl_caps.js \
		--js src/graphics_adapters/virtio_gpu/tgsi.js --js src/graphics_adapters/virtio_gpu/tgsi_vgpu10.js \
		--js src/graphics_adapters/virtio_gpu/virgl_context.js --js src/graphics_adapters/virtio_gpu/virgl.js \
		--js src/graphics_adapters/virtio_gpu/venus_protocol.js --js src/graphics_adapters/virtio_gpu/venus_device_info.js \
		--js src/graphics_adapters/virtio_gpu/venus_vk_resources.js --js src/graphics_adapters/virtio_gpu/venus_vk_commands.js \
		--js src/graphics_adapters/virtio_gpu/venus_vk_pipeline.js \
		--js src/graphics_adapters/virtio_gpu/venus_vk.js --js src/graphics_adapters/virtio_gpu/venus_state.js --js src/graphics_adapters/virtio_gpu/venus.js \
		--js src/graphics_adapters/virtio_gpu/gfxstream_protocol.js --js src/graphics_adapters/virtio_gpu/gfxstream_vk.js \
		--js src/graphics_adapters/virtio_gpu/gfxstream.js \
		--js src/graphics_adapters/virtio_gpu/virtio_gpu_device.js \
		--js src/graphics_adapters/virtio_gpu/plugin.js

# The architectures beside libv86.js (x86): libv64.js adds x86_64, libv86-arm.js the ARM virt machine
# (src/browser/architectures.js); -debug: DEBUG on, readable. The ARM code (from v64) is not written for
# Closure's type checks: its bundle is compiled without them
ARCH_COMMON=src/cjs.js src/browser/architectures.js
# (src/arm/graphics.js: the display hub and what it imports)
ARM_FILES=$(shell find src/arm -name '*.js' ! -path 'src/arm/parallel/vcpu_*') src/display.js src/bus.js src/log.js src/const.js src/lib.js
build/libv64.js: $(CLOSURE) src/arch/x86_64.js src/browser/architectures.js
	mkdir -p build
	java -jar $(CLOSURE) --js_output_file $@ --define=DEBUG=false --define=ARCH_PLUGINS=true $(CLOSURE_FLAGS) \
		--compilation_level SIMPLE --jscomp_off=missingProperties \
		--output_wrapper ';(function(){%output%}).call(this);' \
		--js $(ARCH_COMMON) --js src/arch/x86_64.js
build/libv64-debug.js: $(CLOSURE) src/arch/x86_64.js src/browser/architectures.js
	mkdir -p build
	java -jar $(CLOSURE) --js_output_file $@ --define=DEBUG=true --define=ARCH_PLUGINS=true $(CLOSURE_FLAGS) $(CLOSURE_READABLE) \
		--compilation_level SIMPLE --jscomp_off=missingProperties \
		--output_wrapper ';(function(){%output%}).call(this);' \
		--js $(ARCH_COMMON) --js src/arch/x86_64.js
build/libv86-arm.js: $(CLOSURE) src/arch/arm.js src/browser/architectures.js $(ARM_FILES)
	mkdir -p build
	java -jar $(CLOSURE) --js_output_file $@ --define=DEBUG=false --define=ARCH_PLUGINS=true --language_in ECMASCRIPT_NEXT --language_out ECMASCRIPT_2020 --warning_level QUIET \
		--compilation_level SIMPLE --jscomp_off=missingProperties \
		--output_wrapper ';(function(){%output%}).call(this);' \
		--js $(ARCH_COMMON) --js $(ARM_FILES) --js src/arch/arm.js
build/libv86-arm-debug.js: $(CLOSURE) src/arch/arm.js src/browser/architectures.js $(ARM_FILES)
	mkdir -p build
	java -jar $(CLOSURE) --js_output_file $@ --define=DEBUG=true --define=ARCH_PLUGINS=true --language_in ECMASCRIPT_NEXT --language_out ECMASCRIPT_2020 --warning_level QUIET $(CLOSURE_READABLE) \
		--compilation_level SIMPLE --jscomp_off=missingProperties \
		--output_wrapper ';(function(){%output%}).call(this);' \
		--js $(ARCH_COMMON) --js $(ARM_FILES) --js src/arch/arm.js
architectures: build/libv64.js build/libv86-arm.js build/libv64-debug.js build/libv86-arm-debug.js

CORE_FILES:=$(addprefix src/,$(CORE_FILES))
LIB_FILES:=$(addprefix lib/,$(LIB_FILES))
BROWSER_FILES:=$(addprefix src/browser/,$(BROWSER_FILES))

build/v86_all.js: $(CLOSURE) src/*.js src/browser/*.js lib/*.js
	mkdir -p build
	-ls -lh build/v86_all.js
	java -jar $(CLOSURE) \
		--js_output_file build/v86_all.js\
		--define=DEBUG=false\
		--define=ARCH_PLUGINS=true\
		$(CLOSURE_SOURCE_MAP)\
		$(CLOSURE_FLAGS)\
		--compilation_level ADVANCED\
		--js $(CORE_FILES)\
		--js $(LIB_FILES)\
		--js $(BROWSER_FILES)\
		--js src/browser/main.js
	ls -lh build/v86_all.js

build/v86_all_debug.js: $(CLOSURE) src/*.js src/browser/*.js lib/*.js
	mkdir -p build
	java -jar $(CLOSURE) \
		--js_output_file build/v86_all_debug.js\
		--define=DEBUG=true\
		--define=ARCH_PLUGINS=true\
		$(CLOSURE_SOURCE_MAP)\
		$(CLOSURE_FLAGS)\
		--compilation_level ADVANCED\
		--js $(CORE_FILES)\
		--js $(LIB_FILES)\
		--js $(BROWSER_FILES)\
		--js src/browser/main.js

build/libv86.js: $(CLOSURE) src/*.js lib/*.js src/browser/*.js
	mkdir -p build
	-ls -lh build/libv86.js
	java -jar $(CLOSURE) \
		--js_output_file build/libv86.js\
		--define=DEBUG=false --define=ARCH_PLUGINS=true\
		$(CLOSURE_FLAGS)\
		--compilation_level SIMPLE\
		--jscomp_off=missingProperties\
		--output_wrapper ';(function(){%output%}).call(this);'\
		--js $(CORE_FILES)\
		--js $(BROWSER_FILES)\
		--js $(LIB_FILES)
	ls -lh build/libv86.js

build/libv86.mjs: $(CLOSURE) src/*.js lib/*.js src/browser/*.js
	mkdir -p build
	-ls -lh build/libv86.js
	java -jar $(CLOSURE) \
		--js_output_file build/libv86.mjs\
		--define=DEBUG=false --define=ARCH_PLUGINS=true\
		$(CLOSURE_FLAGS)\
		--compilation_level SIMPLE\
		--jscomp_off=missingProperties\
		--output_wrapper ';let module = {exports:{}}; %output%; export default module.exports.V86; export let {V86, CPU} = module.exports;'\
		--js $(CORE_FILES)\
		--js $(BROWSER_FILES)\
		--js $(LIB_FILES)\
		--chunk_output_type=ES_MODULES\
		--emit_use_strict=false
	ls -lh build/libv86.mjs

build/libv86-debug.js: $(CLOSURE) src/*.js lib/*.js src/browser/*.js
	mkdir -p build
	java -jar $(CLOSURE) \
		--js_output_file build/libv86-debug.js\
		--define=DEBUG=true --define=ARCH_PLUGINS=true\
		$(CLOSURE_FLAGS)\
		$(CLOSURE_READABLE)\
		--compilation_level SIMPLE\
		--jscomp_off=missingProperties\
		--output_wrapper ';(function(){%output%}).call(this);'\
		--js $(CORE_FILES)\
		--js $(BROWSER_FILES)\
		--js $(LIB_FILES)
	ls -lh build/libv86-debug.js

build/libv86-debug.mjs: $(CLOSURE) src/*.js lib/*.js src/browser/*.js
	mkdir -p build
	java -jar $(CLOSURE) \
		--js_output_file build/libv86-debug.mjs\
		--define=DEBUG=true --define=ARCH_PLUGINS=true\
		$(CLOSURE_FLAGS)\
		$(CLOSURE_READABLE)\
		--compilation_level SIMPLE\
		--jscomp_off=missingProperties\
		--output_wrapper ';let module = {exports:{}}; %output%; export default module.exports.V86; export let {V86, CPU} = module.exports;'\
		--js $(CORE_FILES)\
		--js $(BROWSER_FILES)\
		--js $(LIB_FILES)\
		--chunk_output_type=ES_MODULES\
		--emit_use_strict=false
	ls -lh build/libv86-debug.mjs

src/rust/gen/jit.rs: $(JIT_DEPENDENCIES)
	./gen/generate_jit.js --output-dir build/ --table jit
src/rust/gen/jit0f.rs: $(JIT_DEPENDENCIES)
	./gen/generate_jit.js --output-dir build/ --table jit0f

src/rust/gen/interpreter.rs: $(INTERPRETER_DEPENDENCIES)
	./gen/generate_interpreter.js --output-dir build/ --table interpreter
src/rust/gen/interpreter0f.rs: $(INTERPRETER_DEPENDENCIES)
	./gen/generate_interpreter.js --output-dir build/ --table interpreter0f

src/rust/gen/interpreter64.rs: $(INTERPRETER_DEPENDENCIES)
	./gen/generate_interpreter.js --output-dir build/ --table interpreter64
src/rust/gen/interpreter0f64.rs: $(INTERPRETER_DEPENDENCIES)
	./gen/generate_interpreter.js --output-dir build/ --table interpreter0f64

src/rust/gen/decoded.rs: gen/generate_decoded.js src/rust/gen/interpreter.rs src/rust/gen/interpreter0f.rs
	./gen/generate_decoded.js

src/rust/gen/analyzer.rs: $(ANALYZER_DEPENDENCIES)
	./gen/generate_analyzer.js --output-dir build/ --table analyzer
src/rust/gen/analyzer0f.rs: $(ANALYZER_DEPENDENCIES)
	./gen/generate_analyzer.js --output-dir build/ --table analyzer0f

build/vcpu-worker.js: src/parallel/control.js src/parallel/relocate.js src/parallel/vcpu_worker.js tools/build_vcpu_worker.mjs
	mkdir -p build/
	./tools/build_vcpu_worker.mjs build/vcpu-worker.js

build/v86-parallel.wasm: $(RUST_FILES) build/softfloat.o build/zstddeclib.o Cargo.toml tools/parallel_wasm.mjs
	mkdir -p build/
	CARGO_TARGET_DIR=build/parallel cargo rustc --release --features parallel $(CARGO_FLAGS_PARALLEL)
	./tools/parallel_wasm.mjs build/parallel/wasm32-unknown-unknown/release/v86.wasm build/v86-parallel.wasm

build/v86-parallel-seqcst.wasm: $(RUST_FILES) build/softfloat.o build/zstddeclib.o Cargo.toml tools/parallel_wasm.mjs
	mkdir -p build/
	CARGO_TARGET_DIR=build/parallel-seqcst cargo rustc --release --features seqcst $(CARGO_FLAGS_PARALLEL)
	./tools/parallel_wasm.mjs build/parallel-seqcst/wasm32-unknown-unknown/release/v86.wasm build/v86-parallel-seqcst.wasm

build/v86-parallel-debug.wasm: $(RUST_FILES) build/softfloat.o build/zstddeclib.o Cargo.toml tools/parallel_wasm.mjs
	mkdir -p build/
	CARGO_TARGET_DIR=build/parallel cargo rustc --features parallel $(CARGO_FLAGS_PARALLEL)
	./tools/parallel_wasm.mjs build/parallel/wasm32-unknown-unknown/debug/v86.wasm build/v86-parallel-debug.wasm

build/v86.wasm: $(RUST_FILES) build/softfloat.o build/zstddeclib.o Cargo.toml
	mkdir -p build/
	-BLOCK_SIZE=K ls -l build/v86.wasm
	cargo rustc --release $(CARGO_FLAGS)
	cp build/wasm32-unknown-unknown/release/v86.wasm build/v86.wasm
	-$(WASM_OPT) && wasm-opt -O2 --strip-debug build/v86.wasm -o build/v86.wasm
	BLOCK_SIZE=K ls -l build/v86.wasm

build/v86-debug.wasm: $(RUST_FILES) build/softfloat.o build/zstddeclib.o Cargo.toml
	mkdir -p build/
	-BLOCK_SIZE=K ls -l build/v86-debug.wasm
	cargo rustc $(CARGO_FLAGS)
	cp build/wasm32-unknown-unknown/debug/v86.wasm build/v86-debug.wasm
	BLOCK_SIZE=K ls -l build/v86-debug.wasm

build/v86-fallback.wasm: $(RUST_FILES) build/softfloat.o build/zstddeclib.o Cargo.toml
	mkdir -p build/
	cargo rustc --release $(CARGO_FLAGS_SAFE)
	cp build/wasm32-unknown-unknown/release/v86.wasm build/v86-fallback.wasm || true

# x86_64 cores (feature x86_64: long mode, the 64-bit interpreter and jit64), beside the 32-bit ones above;
# libv64.js makes cpu_type "x86_64" load them (src/browser/architectures.js)
build/v64.wasm: $(RUST_FILES) build/softfloat.o build/zstddeclib.o Cargo.toml
	mkdir -p build/
	CARGO_TARGET_DIR=build/x64 cargo rustc --release --features x86_64 $(CARGO_FLAGS)
	cp build/x64/wasm32-unknown-unknown/release/v86.wasm build/v64.wasm
	-$(WASM_OPT) && wasm-opt -O2 --strip-debug build/v64.wasm -o build/v64.wasm
	BLOCK_SIZE=K ls -l build/v64.wasm

build/v64-debug.wasm: $(RUST_FILES) build/softfloat.o build/zstddeclib.o Cargo.toml
	mkdir -p build/
	CARGO_TARGET_DIR=build/x64 cargo rustc --features x86_64 $(CARGO_FLAGS)
	cp build/x64/wasm32-unknown-unknown/debug/v86.wasm build/v64-debug.wasm

# the x86_64 core with the profiler's counters (tests/x64: X64_TEST_WASM=build/v86-prof.wasm PROFILER_STATS=1)
build/v64-prof.wasm: $(RUST_FILES) build/softfloat.o build/zstddeclib.o Cargo.toml
	mkdir -p build/
	CARGO_TARGET_DIR=build/x64-prof cargo rustc --release --features x86_64,profiler $(CARGO_FLAGS)
	cp build/x64-prof/wasm32-unknown-unknown/release/v86.wasm build/v64-prof.wasm

build/v64-fallback.wasm: $(RUST_FILES) build/softfloat.o build/zstddeclib.o Cargo.toml
	mkdir -p build/
	CARGO_TARGET_DIR=build/x64 cargo rustc --release --features x86_64 $(CARGO_FLAGS_SAFE)
	cp build/x64/wasm32-unknown-unknown/release/v86.wasm build/v64-fallback.wasm || true

build/v64-parallel.wasm: $(RUST_FILES) build/softfloat.o build/zstddeclib.o Cargo.toml tools/parallel_wasm.mjs
	mkdir -p build/
	CARGO_TARGET_DIR=build/parallel64 cargo rustc --release --features parallel,x86_64 $(CARGO_FLAGS_PARALLEL)
	./tools/parallel_wasm.mjs build/parallel64/wasm32-unknown-unknown/release/v86.wasm build/v64-parallel.wasm

build/v64-parallel-seqcst.wasm: $(RUST_FILES) build/softfloat.o build/zstddeclib.o Cargo.toml tools/parallel_wasm.mjs
	mkdir -p build/
	CARGO_TARGET_DIR=build/parallel64-seqcst cargo rustc --release --features seqcst,x86_64 $(CARGO_FLAGS_PARALLEL)
	./tools/parallel_wasm.mjs build/parallel64-seqcst/wasm32-unknown-unknown/release/v86.wasm build/v64-parallel-seqcst.wasm

build/v64-parallel-debug.wasm: $(RUST_FILES) build/softfloat.o build/zstddeclib.o Cargo.toml tools/parallel_wasm.mjs
	mkdir -p build/
	CARGO_TARGET_DIR=build/parallel64 cargo rustc --features parallel,x86_64 $(CARGO_FLAGS_PARALLEL)
	./tools/parallel_wasm.mjs build/parallel64/wasm32-unknown-unknown/debug/v86.wasm build/v64-parallel-debug.wasm

cores: build/v86.wasm build/v86-parallel.wasm build/v86-parallel-seqcst.wasm build/v64.wasm build/v64-parallel.wasm build/v64-parallel-seqcst.wasm

debug-with-profiler: $(RUST_FILES) build/softfloat.o build/zstddeclib.o Cargo.toml
	mkdir -p build/
	cargo rustc --features profiler $(CARGO_FLAGS)
	cp build/wasm32-unknown-unknown/debug/v86.wasm build/v86-debug.wasm || true

with-profiler: $(RUST_FILES) build/softfloat.o build/zstddeclib.o Cargo.toml
	mkdir -p build/
	cargo rustc --release --features profiler $(CARGO_FLAGS)
	cp build/wasm32-unknown-unknown/release/v86.wasm build/v86.wasm || true

watch:
	cargo watch -x 'rustc $(CARGO_FLAGS)' -s 'cp build/wasm32-unknown-unknown/debug/v86.wasm build/v86-debug.wasm'

build/softfloat.o: lib/softfloat/softfloat.c
	mkdir -p build
	clang -c -Wall \
	    --target=wasm32 -O3 -flto -nostdlib -fvisibility=hidden -ffunction-sections -fdata-sections \
	    -DSOFTFLOAT_FAST_INT64 -DINLINE_LEVEL=5 -DSOFTFLOAT_FAST_DIV32TO16 -DSOFTFLOAT_FAST_DIV64TO32 \
	    -o build/softfloat.o \
	    lib/softfloat/softfloat.c

# The ARM core (an AArch64 CPU for the virt machine, taken from v64): its own crate in a64/, its own
# target directory, SoftFloat with the ARM specialization (tools/softfloat_arm.mjs)
A64_RUST_FILES=$(shell find a64/src -name '*.rs')
CARGO_FLAGS_ARM64=\
		--target wasm32-unknown-unknown \
		--features aarch64 \
		-- \
		-C linker=../tools/rust-lld-wrapper \
		-C link-args="--import-table --global-base=4096 $(STRIP_DEBUG_FLAG)" \
		-C link-args="../build/softfloat_arm.o" \
		-C link-args="../build/zstddeclib.o" \
		--verbose \
		-C target-feature=+bulk-memory -C target-feature=+multivalue -C target-feature=+simd128

build/softfloat_arm.o: lib/softfloat/softfloat.c tools/softfloat_arm.mjs
	mkdir -p build
	node tools/softfloat_arm.mjs lib/softfloat/softfloat.c build/softfloat_arm.c
	clang -c -Wall \
	    --target=wasm32 -O3 -flto -nostdlib -fvisibility=hidden -ffunction-sections -fdata-sections \
	    -DSOFTFLOAT_FAST_INT64 -DINLINE_LEVEL=5 -DSOFTFLOAT_FAST_DIV32TO16 -DSOFTFLOAT_FAST_DIV64TO32 \
	    -DSOFTFLOAT_ROUND_ODD \
	    -o build/softfloat_arm.o \
	    build/softfloat_arm.c

build/v86-arm64.wasm: $(A64_RUST_FILES) build/softfloat_arm.o build/zstddeclib.o a64/Cargo.toml
	mkdir -p build/
	cd a64 && CARGO_TARGET_DIR=../build/arm64 cargo rustc --release $(CARGO_FLAGS_ARM64)
	cp build/arm64/wasm32-unknown-unknown/release/v86.wasm build/v86-arm64.wasm
	BLOCK_SIZE=K ls -l build/v86-arm64.wasm

# The ARM core with its cores in vCPU workers: atomics, the memory imported (shared), relocations kept
CARGO_FLAGS_ARM64_PARALLEL=$(CARGO_FLAGS_ARM64) -C target-feature=+atomics \
		-C link-args="--import-memory --export-memory --emit-relocs --no-check-features --max-memory=4294967296 --global-base=32768 --export=__heap_base --export=__data_end"

build/v86-arm64-parallel.wasm: $(A64_RUST_FILES) build/softfloat_arm.o build/zstddeclib.o a64/Cargo.toml tools/parallel_wasm_a64.mjs
	mkdir -p build/
	cd a64 && CARGO_TARGET_DIR=../build/arm64-parallel cargo rustc --release --features parallel $(CARGO_FLAGS_ARM64_PARALLEL)
	./tools/parallel_wasm_a64.mjs build/arm64-parallel/wasm32-unknown-unknown/release/v86.wasm build/v86-arm64-parallel.wasm

a64-boot-tests: build/v86-arm64.wasm build/v86-arm64-parallel.wasm
	node tests/a64/boot.mjs 1
	node tests/a64/boot.mjs 2
	A64_PARALLEL=1 node tests/a64/boot.mjs 2
	node tests/a64/net.mjs
	node tests/a64/uefi.mjs 1

build/v86-arm64-debug.wasm: $(A64_RUST_FILES) build/softfloat_arm.o build/zstddeclib.o a64/Cargo.toml
	mkdir -p build/
	cd a64 && CARGO_TARGET_DIR=../build/arm64 cargo rustc $(CARGO_FLAGS_ARM64)
	cp build/arm64/wasm32-unknown-unknown/debug/v86.wasm build/v86-arm64-debug.wasm

build/zstddeclib.o: lib/zstd/zstddeclib.c
	mkdir -p build
	clang -c -Wall \
	    --target=wasm32 -O3 -flto -nostdlib -fvisibility=hidden -ffunction-sections -fdata-sections \
	    -DZSTDLIB_VISIBILITY="" \
	    -o build/zstddeclib.o \
	    lib/zstd/zstddeclib.c

clean:
	-rm build/libv86.js
	-rm build/libv86.mjs
	-rm build/libv86-debug.js
	-rm build/libv86-debug.mjs
	-rm build/v86_all.js
	-rm build/v86.wasm
	-rm build/v86-debug.wasm
	-rm $(INSTRUCTION_TABLES)
	-rm build/*.map
	-rm build/*.wast
	-rm build/*.o
	$(MAKE) -C $(NASM_TEST_DIR) clean

run:
	python3 -m http.server 2> /dev/null

update_version:
	set -e ;\
	COMMIT=`git log --format="%h" -n 1` ;\
	DATE=`git log --date="format:%b %e, %Y %H:%m" --format="%cd" -n 1` ;\
	SEARCH='<code>Version: <a id="version" href="https://github.com/copy/v86/commits/[a-f0-9]\+">[a-f0-9]\+</a> ([^(]\+)</code>' ;\
	REPLACE='<code>Version: <a id="version" href="https://github.com/copy/v86/commits/'$$COMMIT'">'$$COMMIT'</a> ('$$DATE')</code>' ;\
	sed -i "s@$$SEARCH@$$REPLACE@g" index.html ;\
	SEARCH='<script src="build/v86_all.js?[a-f0-9]\+"></script>' ;\
	REPLACE='<script src="build/v86_all.js?'$$COMMIT'"></script>' ;\
	sed -i "s@$$SEARCH@$$REPLACE@g" index.html ;\
	grep $$COMMIT index.html


$(CLOSURE):
	mkdir -p $(CLOSURE_DIR)
	# don't upgrade until https://github.com/google/closure-compiler/issues/3972 is fixed
	wget -nv -O $(CLOSURE) https://repo1.maven.org/maven2/com/google/javascript/closure-compiler/v20210601/closure-compiler-v20210601.jar

build/integration-test-fs/fs.json: images/buildroot-bzimage68.bin
	mkdir -p build/integration-test-fs/flat
	cp images/buildroot-bzimage68.bin build/integration-test-fs/bzImage
	touch build/integration-test-fs/initrd
	cd build/integration-test-fs && tar cfv fs.tar bzImage initrd
	./tools/fs2json.py build/integration-test-fs/fs.tar --out build/integration-test-fs/fs.json
	./tools/copy-to-sha256.py build/integration-test-fs/fs.tar build/integration-test-fs/flat
	rm build/integration-test-fs/fs.tar build/integration-test-fs/bzImage build/integration-test-fs/initrd

tests: build/v86-debug.wasm build/integration-test-fs/fs.json
	LOG_LEVEL=3 ./tests/full/run.js

tests-release: build/libv86.js build/v86.wasm build/integration-test-fs/fs.json
	TEST_RELEASE_BUILD=1 ./tests/full/run.js

nasmtests: build/v86-debug.wasm
	$(NASM_TEST_DIR)/create_tests.js
	$(NASM_TEST_DIR)/gen_fixtures.js
	$(NASM_TEST_DIR)/run.js

nasmtests-force-jit: build/v86-debug.wasm
	$(NASM_TEST_DIR)/create_tests.js
	$(NASM_TEST_DIR)/gen_fixtures.js
	$(NASM_TEST_DIR)/run.js --force-jit

# The x86_64 tests (long mode, jit64, formerly stubbed instructions, open issues, several cores; tests/x64/Readme.md).
# Known failures are EXPECT: xfail; the run fails on regressions and when an xfail starts passing.
x64tests: build/v86-debug.wasm
	./tests/x64/run.js
	./tests/x64/fuzz.js --seed 1 --count 3000
	./tests/x64/fuzz.js --seed 2 --count 3000

# Check the x64 tests themselves against the host cpu and against qemu
x64tests-validate:
	./tests/x64/run.js --native
	./tests/x64/run.js --qemu

jitpagingtests: build/v86-debug.wasm
	$(MAKE) -C tests/jit-paging test-jit test-jit-smc
	./tests/jit-paging/run.js
	./tests/jit-paging/run-smc.js

qemutests: build/v86-debug.wasm
	$(MAKE) -C tests/qemu test-i386
	LOG_LEVEL=3 ./tests/qemu/run.js build/qemu-test-result
	./tests/qemu/run-qemu.js > build/qemu-test-reference
	diff build/qemu-test-result build/qemu-test-reference

qemutests-release: build/libv86.mjs build/v86.wasm
	$(MAKE) -C tests/qemu test-i386
	TEST_RELEASE_BUILD=1 time ./tests/qemu/run.js build/qemu-test-result
	./tests/qemu/run-qemu.js > build/qemu-test-reference
	diff build/qemu-test-result build/qemu-test-reference

kvm-unit-test: build/v86-debug.wasm
	tests/kvm-unit-tests/build.sh
	tests/kvm-unit-tests/run.mjs tests/kvm-unit-tests/x86/taskswitch.flat
	tests/kvm-unit-tests/run.mjs tests/kvm-unit-tests/x86/taskswitch2.flat
	tests/kvm-unit-tests/run.mjs tests/kvm-unit-tests/x86/realmode.flat
	tests/kvm-unit-tests/run.mjs tests/kvm-unit-tests/x86/pat.flat
	tests/kvm-unit-tests/run.mjs tests/kvm-unit-tests/x86/nx.flat

kvm-unit-test-release: build/libv86.mjs build/v86.wasm
	tests/kvm-unit-tests/build.sh
	TEST_RELEASE_BUILD=1 tests/kvm-unit-tests/run.mjs tests/kvm-unit-tests/x86/taskswitch.flat
	TEST_RELEASE_BUILD=1 tests/kvm-unit-tests/run.mjs tests/kvm-unit-tests/x86/taskswitch2.flat
	TEST_RELEASE_BUILD=1 tests/kvm-unit-tests/run.mjs tests/kvm-unit-tests/x86/realmode.flat
	TEST_RELEASE_BUILD=1 tests/kvm-unit-tests/run.mjs tests/kvm-unit-tests/x86/pat.flat
	TEST_RELEASE_BUILD=1 tests/kvm-unit-tests/run.mjs tests/kvm-unit-tests/x86/nx.flat

expect-tests: build/v86-debug.wasm build/libwabt.cjs
	make -C tests/expect/tests
	./tests/expect/run.js

devices-test: build/v86-debug.wasm
	./tests/devices/virtio_9p.js
	./tests/devices/virtio_console.js
	./tests/devices/fetch_network.js
	USE_VIRTIO=1 ./tests/devices/fetch_network.js
	./tests/devices/fetch_network_post.js
	./tests/devices/wisp_network.js
	./tests/devices/virtio_balloon.js

rust-test: $(RUST_FILES)
	env RUSTFLAGS="-D warnings" RUST_BACKTRACE=full RUST_TEST_THREADS=1 cargo test -- --nocapture
	./tests/rust/verify-wasmgen-dummy-output.js

rust-test-intensive:
	QUICKCHECK_TESTS=100000000 make rust-test

api-tests: build/v86-debug.wasm
	./tests/api/clean-shutdown.js
	./tests/api/state.js
	./tests/api/state-pending-read.js
	./tests/api/reset.js
	./tests/api/floppy.js
	./tests/api/parallel.js
	./tests/api/cdrom-insert-eject.js
	./tests/api/iso9660.js
	./tests/api/serial.js
	./tests/api/reboot.js
	#./tests/api/reboot-buildroot.js # https://github.com/copy/v86/issues/636
	./tests/api/pic.js

all-tests: eslint kvm-unit-test qemutests qemutests-release jitpagingtests api-tests nasmtests nasmtests-force-jit x64tests rust-test tests expect-tests
	# Skipping:
	# - devices-test (hangs)

eslint:
	eslint src tests gen lib examples tools

rustfmt: $(RUST_FILES)
	cargo fmt --all -- --check --config fn_single_line=true,control_brace_style=ClosingNextLine

build/capstone-x86.min.js:
	mkdir -p build
	wget -nv -P build https://github.com/AlexAltea/capstone.js/releases/download/v3.0.5-rc1/capstone-x86.min.js

build/libwabt.cjs:
	mkdir -p build
	wget -nv -P build https://github.com/WebAssembly/wabt/archive/1.0.6.zip
	unzip -j -d build/ build/1.0.6.zip wabt-1.0.6/demo/libwabt.js
	mv build/libwabt.js build/libwabt.cjs
	rm build/1.0.6.zip

build/xterm.js:
	curl https://cdn.jsdelivr.net/npm/xterm@5.2.1/lib/xterm.min.js > build/xterm.js
	curl https://cdn.jsdelivr.net/npm/xterm@5.2.1/lib/xterm.js.map > build/xterm.js.map
	curl https://cdn.jsdelivr.net/npm/xterm@5.2.1/css/xterm.css > build/xterm.css

update-package-json-version:
	git describe --tags --exclude latest | sed 's/-/./' | tr - + | tee build/version
	jq --arg version "$$(cat build/version)" '.version = $$version' package.json > package.json.tmp
	mv package.json.tmp package.json

doc:
	set -e ;\
	COMMIT=`git log --format="%h" -n 1` ;\
	npx typedoc --readme none --customFooterHtml "Commit: <a href='https://github.com/copy/v86/commits/$$COMMIT'><code>$$COMMIT</code></a>" --out ./docs/api ./v86.d.ts

denodoc:
	deno doc --html --name="v86 API" --output=./docs/api ./v86.d.ts

.PHONY: tests

# The front end in Rust (src/frontend, wasm-bindgen): build/frontend/v86_front.js and v86_front_bg.wasm, beside
# the core's build/v86.wasm, which it loads. Needs wasm-bindgen-cli matching the crate's wasm-bindgen (0.2.130).
build/frontend/v86_front.js: src/frontend/Cargo.toml $(shell find src/frontend/src -name '*.rs')
	mkdir -p build/frontend
	cd src/frontend && CARGO_TARGET_DIR=../../build/frontend-target cargo build --target wasm32-unknown-unknown --release
	wasm-bindgen --target web --out-dir build/frontend build/frontend-target/wasm32-unknown-unknown/release/v86_front.wasm
