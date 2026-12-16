// The screen and keyboard of the Rust front end: the VGA in the core (src/rust/cpu/vga_legacy.rs) set up as
// src/vga.js does, the size it reports followed after every slice (src/vga.js sync_from_core), the text cells read
// back for the page; keys as PS/2 scan codes (set 1, as src/browser/keyboard.js sends them) into the core's
// keyboard controller (src/rust/cpu/ps2.rs).

/// struct Svga (src/rust/cpu/vga_legacy.rs): the fields as 32-bit numbers, see VGA_SVGA_FIELDS in src/vga.js
pub const SVGA_MAX_COLS: u32 = 14;
pub const SVGA_MAX_ROWS: u32 = 15;
pub const SVGA_SCREEN_WIDTH: u32 = 9;
pub const SVGA_SCREEN_HEIGHT: u32 = 10;
/// then the answers of vga_update_size and the others
pub const SVGA_ANSWER: u32 = 17;
/// struct VgaRegs: the events for the display
pub const REGS_EVENTS: u32 = 32;
pub const EVENT_SIZE: i32 = 16;
pub const EVENT_SVGA_SIZE: i32 = 2048;
pub const EVENT_MODE: i32 = 64;
/// struct VgaLegacy: graphical_mode (VGA_CORE_FIELDS in src/vga.js)
pub const LEGACY_GRAPHICAL_MODE: u32 = 6;

/// Code page 437's upper half (and the glyphs of the control characters) as Unicode, for the text screen
const CP437_HIGH: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";
const CP437_LOW: &str = " ☺☻♥♦♣♠•◘○◙♂♀♪♫☼►◄↕‼¶§▬↨↑↓→←∟↔▲▼";

pub fn cp437(byte: u8) -> char {
    match byte {
        0..=0x1F => CP437_LOW.chars().nth(byte as usize).unwrap_or(' '),
        0x7F => '⌂',
        0x80..=0xFF => CP437_HIGH.chars().nth(byte as usize - 0x80).unwrap_or(' '),
        _ => byte as char,
    }
}

/// A character typed on a US keyboard: its scan code (set 1) and whether it needs shift
pub fn scancode(c: char) -> Option<(u8, bool)> {
    const LOWER: &[u8] = b"1234567890-=\tqwertyuiop[]\nasdfghjkl;'`\\zxcvbnm,./ ";
    const UPPER: &[u8] = b"!@#$%^&*()_+\tQWERTYUIOP{}\nASDFGHJKL:\"~|ZXCVBNM<>? ";
    const CODES: [u8; 50] = [
        0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, // 1 .. =
        0x0F, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B, 0x1C, // tab q .. ] enter
        0x1E, 0x1F, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29, // a .. ; ' `
        0x2B, 0x2C, 0x2D, 0x2E, 0x2F, 0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x39, // \ z .. / space
    ];
    let b = u8::try_from(c as u32).ok()?;
    if let Some(i) = LOWER.iter().position(|&x| x == b) {
        return Some((CODES[i], false));
    }
    UPPER.iter().position(|&x| x == b).map(|i| (CODES[i], true))
}

pub const LEFT_SHIFT: u8 = 0x2A;
