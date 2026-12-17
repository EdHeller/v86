// The keyboard and mouse of the Rust front end: the page passes its events on (KeyboardEvent.code, mouse
// movement, buttons, wheel) and this turns them into what the core's PS/2 controller (src/rust/cpu/ps2.rs) takes,
// as src/browser/keyboard.js and src/browser/mouse.js do in JavaScript.

use super::{num, Machine};
use wasm_bindgen::prelude::*;

/// KeyboardEvent.code to its scan code (set 1; 0xE0xx: extended) (src/browser/keyboard.js codemap)
const CODES: &[(&str, u16)] = &[
    ("Escape", 0x0001),
    ("Digit1", 0x0002),
    ("Digit2", 0x0003),
    ("Digit3", 0x0004),
    ("Digit4", 0x0005),
    ("Digit5", 0x0006),
    ("Digit6", 0x0007),
    ("Digit7", 0x0008),
    ("Digit8", 0x0009),
    ("Digit9", 0x000A),
    ("Digit0", 0x000B),
    ("Minus", 0x000C),
    ("Equal", 0x000D),
    ("Backspace", 0x000E),
    ("Tab", 0x000F),
    ("KeyQ", 0x0010),
    ("KeyW", 0x0011),
    ("KeyE", 0x0012),
    ("KeyR", 0x0013),
    ("KeyT", 0x0014),
    ("KeyY", 0x0015),
    ("KeyU", 0x0016),
    ("KeyI", 0x0017),
    ("KeyO", 0x0018),
    ("KeyP", 0x0019),
    ("BracketLeft", 0x001A),
    ("BracketRight", 0x001B),
    ("Enter", 0x001C),
    ("ControlLeft", 0x001D),
    ("KeyA", 0x001E),
    ("KeyS", 0x001F),
    ("KeyD", 0x0020),
    ("KeyF", 0x0021),
    ("KeyG", 0x0022),
    ("KeyH", 0x0023),
    ("KeyJ", 0x0024),
    ("KeyK", 0x0025),
    ("KeyL", 0x0026),
    ("Semicolon", 0x0027),
    ("Quote", 0x0028),
    ("Backquote", 0x0029),
    ("ShiftLeft", 0x002A),
    ("Backslash", 0x002B),
    ("KeyZ", 0x002C),
    ("KeyX", 0x002D),
    ("KeyC", 0x002E),
    ("KeyV", 0x002F),
    ("KeyB", 0x0030),
    ("KeyN", 0x0031),
    ("KeyM", 0x0032),
    ("Comma", 0x0033),
    ("Period", 0x0034),
    ("Slash", 0x0035),
    ("ShiftRight", 0x0036),
    ("NumpadMultiply", 0x0037),
    ("AltLeft", 0x0038),
    ("Space", 0x0039),
    ("CapsLock", 0x003A),
    ("F1", 0x003B),
    ("F2", 0x003C),
    ("F3", 0x003D),
    ("F4", 0x003E),
    ("F5", 0x003F),
    ("F6", 0x0040),
    ("F7", 0x0041),
    ("F8", 0x0042),
    ("F9", 0x0043),
    ("F10", 0x0044),
    ("NumLock", 0x0045),
    ("ScrollLock", 0x0046),
    ("Numpad7", 0x0047),
    ("Numpad8", 0x0048),
    ("Numpad9", 0x0049),
    ("NumpadSubtract", 0x004A),
    ("Numpad4", 0x004B),
    ("Numpad5", 0x004C),
    ("Numpad6", 0x004D),
    ("NumpadAdd", 0x004E),
    ("Numpad1", 0x004F),
    ("Numpad2", 0x0050),
    ("Numpad3", 0x0051),
    ("Numpad0", 0x0052),
    ("NumpadDecimal", 0x0053),
    ("IntlBackslash", 0x0056),
    ("F11", 0x0057),
    ("F12", 0x0058),
    ("KanaMode", 0x0070),
    ("IntlRo", 0x0073),
    ("Convert", 0x0079),
    ("NonConvert", 0x007B),
    ("IntlYen", 0x007D),
    ("NumpadComma", 0x007E),
    ("NumpadEnter", 0xE01C),
    ("ControlRight", 0xE01D),
    ("NumpadDivide", 0xE035),
    ("PrintScreen", 0x0063),
    ("AltRight", 0xE038),
    ("Home", 0xE047),
    ("ArrowUp", 0xE048),
    ("PageUp", 0xE049),
    ("ArrowLeft", 0xE04B),
    ("ArrowRight", 0xE04D),
    ("End", 0xE04F),
    ("ArrowDown", 0xE050),
    ("PageDown", 0xE051),
    ("Insert", 0xE052),
    ("Delete", 0xE053),
    ("MetaLeft", 0xE05B),
    ("OSLeft", 0xE05B),
    ("MetaRight", 0xE05C),
    ("OSRight", 0xE05C),
    ("ContextMenu", 0xE05D),
];

fn scancode_of(code: &str) -> Option<u16> { CODES.iter().find(|(name, _)| *name == code).map(|&(_, c)| c) }

#[wasm_bindgen]
impl Machine {
    /// A key pressed or released (KeyboardEvent.code, src/browser/keyboard.js): whether it is a key the guest gets
    /// (the page then keeps the browser from acting on it)
    pub fn key_event(&mut self, code: &str, down: bool) -> bool {
        let Some(scancode) = scancode_of(code) else { return false };
        if down {
            if !self.keys_down.contains(&scancode) {
                self.keys_down.push(scancode);
            }
        }
        else {
            self.keys_down.retain(|&k| k != scancode);
        }
        self.send_key(scancode, down);
        true
    }

    /// Every key the guest has as pressed released (the page lost the focus)
    pub fn release_keys(&mut self) {
        for scancode in std::mem::take(&mut self.keys_down) {
            self.send_key(scancode, false);
        }
    }

    /// The mouse moved (pixels; y up is positive, as src/browser/mouse.js sends it)
    pub fn mouse_move(&mut self, dx: f64, dy: f64) {
        self.mouse_pending = super::truthy(&self.call("ps2_mouse_send_delta", &[num(dx), num(dy)]));
    }

    /// The mouse buttons' state
    pub fn mouse_buttons(&self, left: bool, middle: bool, right: bool) {
        self.call("ps2_mouse_send_click", &[num(left as i32 as f64), num(middle as i32 as f64), num(right as i32 as f64)]);
        if let Some(d) = self.virtio_input(false) {
            self.call("virtio_input_click", &[num(d as f64), JsValue::from_bool(left), JsValue::from_bool(middle), JsValue::from_bool(right)]);
        }
    }

    /// The pointer at (x, y) on a screen of width × height, for virtio-input's tablet (src/browser/mouse.js
    /// "mouse-absolute"): whether there is one
    pub fn mouse_absolute(&self, x: f64, y: f64, width: f64, height: f64) -> bool {
        match self.virtio_input(false) {
            Some(d) => {
                self.call("virtio_input_absolute", &[num(d as f64), num(x), num(y), num(width), num(height)]);
                true
            },
            None => false,
        }
    }

    /// The wheel turned (+1 a step up, -1 down: src/browser/mouse.js), and tilted
    pub fn mouse_wheel(&self, dy: f64, dx: f64) {
        self.call("ps2_mouse_wheel", &[num(dy), num(dx)]);
        if let Some(d) = self.virtio_input(false) {
            self.call("virtio_input_wheel", &[num(d as f64), num(dy)]);
        }
    }
}

impl Machine {
    /// virtio-input's keyboard (`keyboard`) or tablet: the core's index of its transport
    pub(crate) fn virtio_input(&self, keyboard: bool) -> Option<i32> {
        let core = self.core.borrow();
        match core.as_ref()?.virtio_input.get() {
            Some((d, k)) if k == keyboard => Some(d),
            _ => None,
        }
    }

    fn send_key(&self, scancode: u16, down: bool) {
        let release = if down { 0 } else { 0x80 };
        if scancode > 0xFF {
            self.send_scancodes(&[(scancode >> 8) as u8, (scancode & 0xFF) as u8 | release]);
        }
        else {
            self.send_scancodes(&[scancode as u8 | release]);
        }
    }

    /// The rest of a large movement, which the controller sends in parts (src/ps2.js schedule_flush)
    pub(crate) fn flush_mouse(&mut self) {
        if self.mouse_pending {
            self.mouse_pending = super::truthy(&self.call("ps2_mouse_flush", &[]));
        }
    }
}
