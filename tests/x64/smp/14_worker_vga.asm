; EXPECT: pass
; V86: {"acpi": true, "cpu_cores": 2, "cpu_workers": true, "vcpu_worker_url": "src/parallel/vcpu_worker.js", "wasm_path": "build/v86-parallel-debug.wasm"}
; DESC: a core in a Web Worker writes and reads the VGA's legacy window (0xB8000, text mode): its accesses reach the main thread's memory map handler, which is the core's planar memory
%include "inc/pm32.inc"

%define AP_DONE    0x800
%define AP_READ    0x804

test_main:
    mov dword [AP_DONE], 0
    mov dword [AP_READ], 0

    mov esi, ap_src
    mov edi, 0x9000
    mov ecx, ap_end - ap_entry
    cld
    rep movsb

    mov dword [0xFEE00310], 1 << 24
    mov dword [0xFEE00300], 0x0000C500
    mov dword [0xFEE00300], 0x00008500
    mov dword [0xFEE00300], 0x00000609

    mov ecx, 20000000
.wait:
    cmp dword [AP_DONE], 1
    je .check
    dec ecx
    jnz .wait
    FAIL16 1
.check:
    cmp dword [AP_READ], 0x1F691F48         ; what the worker read back
    je .bsp_reads
    FAIL16 2
.bsp_reads:
    cmp dword [0xB8F00], 0x1F691F48         ; the same cells, read by this core
    je .done
    FAIL16 3
.done:
    PASS

ap_src:
section .ap vstart=0x9000 follows=.text align=1
bits 16
ap_entry:
    cli
    xor ax, ax
    mov ds, ax
    lgdt [gdt_ptr]
    mov eax, cr0
    or eax, 1
    mov cr0, eax
    jmp dword 0x08:ap32
bits 32
ap32:
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov ss, ax
    mov esp, 0x68000
    mov dword [0xB8F00], 0x1F691F48         ; "Hi", white on blue
    mov eax, [0xB8F00]
    mov [AP_READ], eax
    mov dword [AP_DONE], 1
.idle:
    hlt
    jmp .idle
ap_end:
