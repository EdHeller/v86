; EXPECT: pass
; DESC: a #NP while delivering a #GP (the #GP gate not present) is a double fault: #DF with error code 0, not #NP (OpenBSD's crash recursed through nested page faults until the host's stack overflowed)
%include "inc/pm32.inc"

test_main:
    ; the #GP gate not present
    and byte [IDT_BASE + 13 * 8 + 5], 0x7F
    TRAP_BEGIN
        mov ax, 0x1234              ; a selector beyond the GDT: #GP
        mov ds, ax
    TRAP_END 1, 8
    cmp dword [EXC_ERR], 0
    je .ok
    FAIL16 2
.ok:
    mov ax, 0x10
    mov ds, ax
    PASS
