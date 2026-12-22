; EXPECT: pass
; DESC: 16-bit code entered above 64k (a 32-bit far jump to a 16-bit segment with a 4 GB limit) runs there: the IP does not wrap after each instruction (9legacy's switch to real mode, jmp 0x18:0x100229)
%include "inc/pm32.inc"

%define CODE16_AT 0x100229

test_main:
    ; the 16-bit code segment (selector 0x18: base 0, limit 4 GB, D=0)
    mov esi, gdt
    mov edi, 0x900
    mov ecx, 24
    rep movsb
    mov dword [0x918], 0x0000FFFF
    mov dword [0x91C], 0x008F9A00
    lgdt [my_gdt_ptr]
    ; copy the 16-bit code to 0x100229
    mov esi, code16
    mov edi, CODE16_AT
    mov ecx, code16_end - code16
    rep movsb
    mov dword [0x700], 0
    jmp dword 0x18:CODE16_AT
back32:
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov ss, ax
    cmp dword [0x700], 0x600DC0DE
    je .ok
    FAIL16 1
.ok:
    cmp dword [0x704], 7
    je .ok2
    FAIL16 2
.ok2:
    PASS

bits 16
code16:
    ; (several instructions: each one used to move the IP back by 64k)
    xor eax, eax
    inc eax
    add eax, 2
    add eax, 4
    mov dword [0x704], eax
    mov dword [0x700], 0x600DC0DE
    jmp dword 0x08:back32
code16_end:
bits 32

my_gdt_ptr:
    dw 4 * 8 - 1
    dd 0x900
