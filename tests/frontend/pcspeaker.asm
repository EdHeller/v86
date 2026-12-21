; A boot sector for tests/frontend/sb16.mjs: PIT counter 2 in mode 3 at 1193 (1000 Hz), the speaker's gate opened
; (port 0x61 bits 0 and 1), then "Z" on COM1 and a halt.
org 0x7C00
bits 16
    cli
    mov al, 0xB6            ; counter 2, low then high byte, mode 3, binary
    out 0x43, al
    mov ax, 1193
    out 0x42, al
    mov al, ah
    out 0x42, al
    in al, 0x61
    or al, 3
    out 0x61, al
    mov dx, 0x3F8
    mov al, 'Z'
    out dx, al
.halt:
    hlt
    jmp .halt
times 510 - ($ - $$) db 0
dw 0xAA55
