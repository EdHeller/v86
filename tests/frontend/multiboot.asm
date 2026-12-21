; A multiboot kernel for tests/frontend/multiboot.mjs (its own address fields: loaded at 1 MB, a memory map asked
; for). On COM1 it writes "M" if EAX has the bootloader's magic (else "X"), the command line, "|", the memory map's
; entries as RAM ranges "start-end;" in hex, "|", the module's first 4 bytes, then "Z", and halts.
bits 32
org 0x100000
MAGIC equ 0x1BADB002
FLAGS equ 0x10002
header:
    dd MAGIC, FLAGS, -(MAGIC + FLAGS)
    dd header, header, load_end, bss_end, start
start:
    mov esp, stack_top
    cmp eax, 0x2BADB002
    mov al, 'X'
    jne .not_magic
    mov al, 'M'
.not_magic:
    call putc
    mov esi, [ebx + 16]                 ; the command line
    test dword [ebx], 4
    jz .no_cmdline
.cmd:
    lodsb
    test al, al
    jz .no_cmdline
    call putc
    jmp .cmd
.no_cmdline:
    mov al, '|'
    call putc
    test dword [ebx], 0x40              ; the memory map
    jz .no_mmap
    mov esi, [ebx + 48]
    mov ecx, [ebx + 44]
    add ecx, esi
.entry:
    cmp esi, ecx
    jae .no_mmap
    mov eax, [esi + 4]
    call puthex
    mov al, '-'
    call putc
    mov eax, [esi + 4]
    add eax, [esi + 12]
    call puthex
    mov al, ';'
    call putc
    add esi, 24
    jmp .entry
.no_mmap:
    mov al, '|'
    call putc
    test dword [ebx], 8                 ; the module
    jz .done
    mov esi, [ebx + 24]
    mov esi, [esi]
    mov ecx, 4
.mod:
    lodsb
    call putc
    loop .mod
.done:
    mov al, 'Z'
    call putc
.halt:
    cli
    hlt
    jmp .halt

putc:
    push edx
    mov dx, 0x3F8
    out dx, al
    pop edx
    ret

puthex:                                 ; eax as 8 hex digits
    push ecx
    push edx
    mov edx, eax
    mov ecx, 8
.digit:
    rol edx, 4
    mov al, dl
    and al, 15
    add al, '0'
    cmp al, '9'
    jbe .out
    add al, 'A' - '9' - 1
.out:
    call putc
    loop .digit
    pop edx
    pop ecx
    ret
load_end:
    times 4096 db 0
stack_top:
bss_end:
