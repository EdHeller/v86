// Sound, and the core's other events (src/rust/cpu/events.rs, src/cpu.js drain_core_events): the queue is taken
// after every slice. The PC speaker's gate and tone (PIT counter 2) and the SB16 (src/sb16.js: the core's
// src/rust/cpu/sb16.rs is the device; here its rate, its DAC turned on and off) are kept as the
// sound's state for the page, which plays them (WebAudio: rust.html, src/browser/rust_v86.js). The page asks for
// the DAC's samples as it needs them (src/browser/speaker.js "dac-request-data"): dac_take. The mixer's volumes,
// gains, treble and bass (src/browser/speaker.js's mixer) are not applied yet.
// Also kept: whether the guest turned the PS/2 mouse on and the VMware pointer's mode; the guest's clipboard
// texts are taken (and dropped) so they don't pile up; the serial and parallel lines' events are dropped.

use super::Machine;
use js_sys::{Float32Array, Float64Array, Int32Array};
use wasm_bindgen::prelude::*;

const PCSPEAKER_ENABLE: i32 = 1;
const PCSPEAKER_DISABLE: i32 = 2;
const PCSPEAKER_UPDATE: i32 = 3;
const MOUSE_ENABLE: i32 = 6;
const VMWARE_ABSOLUTE: i32 = 9;
const VMWARE_CLIPBOARD_GUEST: i32 = 10;
const SB16_BASE: i32 = 11;
/// src/rust/cpu/sb16.rs EV_*
const SB16_RATE: i32 = 0;
const SB16_DAC_ENABLE: i32 = 1;
const SB16_DAC_DISABLE: i32 = 2;
/// The PIT's input clock (kHz: src/browser/speaker.js OSCILLATOR_FREQ)
const OSCILLATOR_FREQ: f64 = 1193.1816666;

/// The sound as the core last reported it
#[derive(Default)]
pub(crate) struct Sound {
    pub speaker_gate: bool,
    pub speaker_mode: i32,
    pub speaker_reload: i32,
    pub dac_enabled: bool,
    pub dac_rate: f64,
    pub mouse_enabled: bool,
    pub vmware_absolute: bool,
}

impl Machine {
    /// The core's events of the last slice
    pub(crate) fn drain_events(&mut self) {
        let count = self.call("events_count", &[]).as_f64().unwrap_or(0.0) as u32;
        if count == 0 {
            return;
        }
        let at = self.call("events_ptr", &[]).as_f64().unwrap_or(0.0) as u32;
        let memory = self.memory();
        // 24 bytes each: kind, b, c, padding, a (a double)
        let words = Int32Array::new_with_byte_offset_and_length(&memory, at, 6 * count).to_vec();
        let doubles = Float64Array::new_with_byte_offset_and_length(&memory, at, 3 * count).to_vec();
        self.call("events_clear", &[]);
        for i in 0..count as usize {
            let (kind, b, a) = (words[6 * i], words[6 * i + 1], doubles[3 * i + 2]);
            let s = &mut self.sound;
            match kind {
                PCSPEAKER_ENABLE => s.speaker_gate = true,
                PCSPEAKER_DISABLE => s.speaker_gate = false,
                PCSPEAKER_UPDATE => { s.speaker_mode = a as i32; s.speaker_reload = b; },
                MOUSE_ENABLE => s.mouse_enabled = true,
                VMWARE_ABSOLUTE => s.vmware_absolute = a != 0.0,
                VMWARE_CLIPBOARD_GUEST => { self.call("vmware_clipboard_guest_pop", &[]); },
                k if k >= SB16_BASE && k < SB16_BASE + 9 => match k - SB16_BASE {
                    SB16_RATE => s.dac_rate = a,
                    SB16_DAC_ENABLE => s.dac_enabled = true,
                    SB16_DAC_DISABLE => s.dac_enabled = false,
                    // (the mixer: not applied)
                    _ => {},
                },
                _ => {},
            }
        }
    }
}

#[wasm_bindgen]
impl Machine {
    /// The sound's state: [the PC speaker's tone in Hz (0: silent: its gate closed, or counter 2 not in mode 3),
    /// the DAC on (1) or off (0), its sampling rate]
    pub fn sound_state(&self) -> Vec<f64> {
        let s = &self.sound;
        let tone = if s.speaker_gate && s.speaker_mode == 3 && s.speaker_reload > 0 {
            OSCILLATOR_FREQ * 1000.0 / s.speaker_reload as f64
        }
        else {
            0.0
        };
        vec![tone, s.dac_enabled as i32 as f64, s.dac_rate]
    }

    /// The SB16's next samples (src/sb16.js "dac-request-data", dac_send): the left channel's, then the right's
    /// (as many), empty when it has none
    pub fn dac_take(&self) -> Float32Array {
        if !self.sound_present {
            return Float32Array::new_with_length(0);
        }
        self.call("sb16_dac_request", &[]);
        let n = self.call("sb16_dac_take", &[]).as_f64().unwrap_or(0.0) as u32;
        if n == 0 {
            return Float32Array::new_with_length(0);
        }
        let at = self.call("sb16_dac_samples", &[]).as_f64().unwrap_or(0.0) as u32;
        Float32Array::new_with_byte_offset_and_length(&self.memory(), at, 2 * n).slice(0, 2 * n)
    }

    /// Whether the guest turned the PS/2 mouse on (the page may capture the pointer), and whether the VMware
    /// backdoor's pointer is absolute
    pub fn mouse_state(&self) -> Vec<u8> { vec![self.sound.mouse_enabled as u8, self.sound.vmware_absolute as u8] }
}

impl Machine {
    /// The SB16 (src/sb16.js: on unless another sound card is chosen): the core's device
    pub(crate) fn sound_setup(&mut self) {
        self.call("sb16_init", &[]);
        self.sound.dac_rate = 22050.0;
        self.sound_present = true;
    }
}
