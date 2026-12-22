; EXPECT: pass
; DESC: CR3's low bits written with 32-bit paging are kept: setting CR4.PAE then loads the PDPT from cr3 & ~31 (OpenBSD's switch to PAE: cr3 = page directory | 0xfe0, the PDPT in that page's last 32 bytes)
%include "inc/pm32.inc"

%define PD32   0x30000
%define PDPT   (PD32 + 0xFE0)
%define PDPAE  0x32000

test_main:
    ; 32-bit paging: one 4 MB page, 0-4 MB identity
    mov edi, PD32
    xor eax, eax
    mov ecx, 1024
    rep stosd
    mov dword [PD32], 0x83
    ; PAE: 0-4 MB identity, and 4-6 MB -> 0 (only mapped with PAE)
    mov edi, PDPAE
    mov ecx, 1024
    rep stosd
    mov dword [PDPAE], 0x83
    mov dword [PDPAE + 8], 0x200083
    mov dword [PDPAE + 16], 0x000083
    ; the PDPT in the page directory's last 32 bytes (its entries 1016-1023: unused here)
    mov dword [PDPT], PDPAE | 1
    mov dword [PDPT + 4], 0
    mov dword [PDPT + 8], 0
    mov dword [PDPT + 12], 0
    mov dword [PDPT + 16], 0
    mov dword [PDPT + 20], 0
    mov dword [PDPT + 24], 0
    mov dword [PDPT + 28], 0

    mov eax, cr4
    or eax, 1 << 4                  ; PSE
    mov cr4, eax
    mov eax, PDPT                   ; = PD32 | 0xfe0
    mov cr3, eax
    mov eax, cr0
    or eax, 1 << 31
    mov cr0, eax

    mov eax, cr3
    cmp eax, PDPT
    je .ok1
    FAIL16 1
.ok1:
    mov dword [0x7F0], 0x12345678
    mov eax, cr4
    or eax, 1 << 5                  ; PAE: the PDPT is loaded from cr3
    mov cr4, eax
    jmp .flush
.flush:
    ; 0x4007F0 is 0x7F0 through the PAE tables
    cmp dword [0x4007F0], 0x12345678
    je .ok2
    FAIL16 2
.ok2:
    mov eax, cr0
    and eax, ~(1 << 31)
    mov cr0, eax
    PASS
