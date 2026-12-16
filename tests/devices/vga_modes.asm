; A boot sector for tools/profile --check-draw: modes 13h, 04h, 12h, 0Dh, 06h and VBE 0x101 in turn, a letter on COM1 at each,
; then G: mode 12h panned (start address, byte and pixel panning) with a split screen (line compare)
;   nasm -f bin -o boot.bin vga_modes.asm, padded to 1474560 bytes, as --fda, with --mark A=A ... --mark F=F --check-draw
; boot sector: each VGA mode in turn, its memory filled with a pattern, a few seconds each (by the BIOS tick)
bits 16
org 0x7C00
start:
    cli
    xor ax, ax
    mov ds, ax
    mov ss, ax
    mov sp, 0x7C00
    sti
    mov si, modes
.next:
    lodsw
    cmp ax, 0xFFFF
    je .done
    push si
    cmp ax, 0x100
    jae .vbe
    int 0x10                ; set the mode (ah = 0, al = mode)
    jmp .fill
.vbe:
    mov bx, ax
    or bx, 0x4000           ; linear frame buffer
    mov ax, 0x4F02
    int 0x10
    jmp .wait               ; (the frame buffer is above 1 MiB: left as the BIOS cleared it, then the palette test)
.fill:
    mov ax, 0xA000
    mov es, ax
    xor di, di
    mov cx, 0xFFFF
    xor al, al
.f:
    stosb
    add al, 37              ; a pattern with every bit pattern
    rol al, 1
    loop .f
    ; every plane written (map mask 0xF) once more with a different pattern for the planar modes
    mov dx, 0x3C4
    mov ax, 0x0F02
    out dx, ax
    mov ax, 0xB800
    mov es, ax
    xor di, di
    mov cx, 0x4000
    mov al, 0x5A
.g:
    stosb
    xor al, 0xC3
    inc al
    loop .g
.wait:
    ; the mode's letter on COM1: the harness checks the drawing there
    mov dx, 0x3F8
    mov al, [letter]
    out dx, al
    inc byte [letter]
    mov cx, 40              ; about two seconds of ticks
.t:
    hlt
    loop .t
    pop si
    jmp .next
.done:
    ; G: mode 12h, the pattern, then the start address 0x0050, byte panning 1, pixel panning 3, the split at line 128
    mov ax, 0x0012
    int 0x10
    mov ax, 0xA000
    mov es, ax
    xor di, di
    mov cx, 0x8000
    mov ax, 0x1234
    rep stosw
    mov dx, 0x3D4
    mov ax, 0x000C          ; start address high
    out dx, ax
    mov ax, 0x500D          ; start address low
    out dx, ax
    mov ax, 0x2008          ; preset row scan: byte panning 1
    out dx, ax
    mov al, 0x07            ; overflow: line compare bit 8 off
    out dx, al
    inc dx
    in al, dx
    and al, 0xEF
    out dx, al
    dec dx
    mov al, 0x09            ; maximum scan line: line compare bit 9 off
    out dx, al
    inc dx
    in al, dx
    and al, 0xBF
    out dx, al
    dec dx
    mov ax, 0x8018          ; line compare 128
    out dx, ax
    mov dx, 0x3DA
    in al, dx               ; the attribute flip-flop to the index
    mov dx, 0x3C0
    mov al, 0x33            ; horizontal pixel panning (palette address source on)
    out dx, al
    mov al, 3
    out dx, al
    mov dx, 0x3F8
    mov al, 'G'
    out dx, al
.end:
    hlt
    jmp .end
letter: db 'A'
modes: dw 0x13, 0x04, 0x12, 0x0D, 0x06, 0x101, 0xFFFF
times 510 - ($ - $$) db 0
dw 0xAA55
