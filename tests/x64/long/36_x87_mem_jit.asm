; EXPECT: pass
; V86: {"jit64_threshold": 10, "sync_jit": true}
; DESC: x87 with memory operands compiled by jit64 (fld/fst/fstp m32 m64, fild/fist/fistp m16 m32 m64, fadd..fdivr and fcom/fcomp m32 m64): every compiled run gives the first (interpreted) run's results and status words, the values are right, and CR0.TS still raises #NM in compiled code
%include "inc/long.inc"

test_main:
    lea rdi, [rel res0]
    call body
    ; the same body, hot: compiled
    xor r12, r12
    mov r13, 20000
.again:
    lea rdi, [rel res1]
    call body
    xor ecx, ecx
.cmp:
    mov rax, [rel res0 + rcx * 8]
    cmp rax, [rel res1 + rcx * 8]
    je .same
    inc r12
.same:
    inc ecx
    cmp ecx, 7
    jne .cmp
    dec r13
    jnz .again
    CHECK_EQ 1, r12, 0
    ; the values
    mov rbx, 0x3FF8000000000000                 ; 1.5
    CHECK_EQ 2, qword [rel res1], rbx
    CHECK_EQ32 3, dword [rel res1 + 12], 0xFFFFFFF9     ; fistp m32 of -7
    CHECK_EQ32 4, dword [rel res1 + 16], 100000          ; fist m32
    movzx eax, word [rel res1 + 20]
    CHECK_EQ 5, rax, 0x8000                     ; fistp m16 of 100000: the integer indefinite
    mov rbx, 0x10000000001
    CHECK_EQ 6, qword [rel res1 + 24], rbx      ; fild / fistp m64
    CHECK_EQ32 7, dword [rel res1 + 32], 0x41100000      ; fst m32 of 9.0
    movzx eax, word [rel res1 + 36]
    CHECK_EQ 8, rax, 9                          ; fist m16
    CHECK_EQ32 9, dword [rel res1 + 40], 0x41100000      ; fstp m32
    mov rbx, 0x3FF0000000000000                 ; 1.0
    CHECK_EQ 10, qword [rel res1 + 48], rbx
    movzx eax, word [rel res1 + 8]
    and eax, 0x4500
    CHECK_EQ 11, rax, 0x4000                    ; fcom m64: equal (C3)
    movzx eax, word [rel res1 + 10]
    and eax, 0x4500
    CHECK_EQ 12, rax, 0x0100                    ; fcomp m32: below (C0)
    movzx eax, word [rel res1 + 46]
    and eax, 0x4500
    CHECK_EQ 13, rax, 0x0100                    ; fcom m32: below (C0)
    ; CR0.TS: the compiled loads raise #NM
    mov ecx, 1000
    call hot
    mov rax, cr0
    or rax, 8
    mov cr0, rax
    TRAP_BEGIN
    mov ecx, 1
    call hot
    TRAP_END 14, 7
    add rsp, 8                                  ; (hot's return address: #NM left it)
    clts
    mov ecx, 1
    call hot
    mov rbx, 0x400E000000000000                 ; 3.75
    CHECK_EQ 15, qword [rel out], rbx
    PASS

; rdi: where the results go
body:
    fninit
    fld qword [rel d1]          ; DD/0: 1.5
    fadd qword [rel d2]         ; DC/0: 3.75
    fmul dword [rel f2]         ; D8/1: 7.5
    fsub qword [rel d1]         ; DC/4: 6
    fsubr dword [rel f9]        ; D8/5: 3
    fdiv qword [rel d2]         ; DC/6: 1.333...
    fdivr dword [rel f2]        ; D8/7: 1.5
    fst qword [rdi]             ; DD/2
    fcom qword [rel d1]         ; DC/2: equal
    fnstsw ax
    mov [rdi + 8], ax
    fcomp dword [rel f9]        ; D8/3: below, pops
    fnstsw ax
    mov [rdi + 10], ax
    fild word [rel w]           ; DF/0: -7
    fistp dword [rdi + 12]      ; DB/3
    fild dword [rel dw]         ; DB/0: 100000
    fist dword [rdi + 16]       ; DB/2
    fistp word [rdi + 20]       ; DF/3: too large for 16 bits
    fild qword [rel big]        ; DF/5
    fistp qword [rdi + 24]      ; DF/7
    fld dword [rel f9]          ; D9/0
    fst dword [rdi + 32]        ; D9/2
    fist word [rdi + 36]        ; DF/2
    fstp dword [rdi + 40]       ; D9/3
    fld qword [rel d2]
    fmul qword [rel d2]         ; DC/1
    fcomp qword [rel d2]        ; DC/3
    fld qword [rel d1]
    fsubr qword [rel d2]        ; DC/5: 0.75
    fdivr qword [rel d1]        ; DC/7: 2
    fadd dword [rel f2]         ; D8/0: 4
    fsub dword [rel f2]         ; D8/4: 2
    fdiv dword [rel f2]         ; D8/6: 1
    fcom dword [rel f2]         ; D8/2: below
    fnstsw ax
    mov [rdi + 46], ax
    fstp qword [rdi + 48]       ; DD/3
    ret

; ecx times: 1.5 + 2.25 to out
hot:
.l:
    fld qword [rel d1]
    fadd qword [rel d2]
    fstp qword [rel out]
    dec ecx
    jnz .l
    ret

section .data
align 16
d1: dq 1.5
d2: dq 2.25
big: dq 0x10000000001
f2: dd 2.0
f9: dd 9.0
dw: dd 100000
w: dw -7
align 16
out: dq 0
res0: times 8 dq 0
res1: times 8 dq 0
