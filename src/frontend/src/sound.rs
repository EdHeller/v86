// Sound, and the core's other events (src/rust/cpu/events.rs, src/cpu.js drain_core_events): the queue is taken
// after every slice. The PC speaker's gate and tone (PIT counter 2) and the SB16 (src/sb16.js: the core's
// src/rust/cpu/sb16.rs is the device; here its rate, its DAC turned on and off) are kept as the
// sound's state for the page, which plays them (WebAudio: rust.html, src/browser/rust_v86.js). The page asks for
// the DAC's samples as it needs them (src/browser/speaker.js "dac-request-data"): dac_take. The mixer's volumes,
// gains, treble and bass (src/browser/speaker.js's SpeakerMixer) are kept here and given to the page as plain
// numbers (mixer_state), which it applies to its WebAudio graph.
// Also kept: whether the guest turned the PS/2 mouse on and the VMware pointer's mode; the guest's clipboard
// texts are taken (and dropped) so they don't pile up; the serial and parallel lines' events are dropped.
// virtio-snd's samples (src/frontend/src/virtio.rs) are taken by dac_take as well.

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
const SB16_VOLUME: i32 = 3;
const SB16_GAIN_LEFT: i32 = 4;
const SB16_GAIN_RIGHT: i32 = 5;
const SB16_TREBLE_LEFT: i32 = 6;
const SB16_TREBLE_RIGHT: i32 = 7;
const SB16_BASS_RIGHT: i32 = 8;
/// src/const.js MIXER_*
const MIXER_CHANNEL_LEFT: i32 = 0;
const MIXER_CHANNEL_RIGHT: i32 = 1;
const MIXER_SRC_MASTER: i32 = 0;
const MIXER_SRC_PCSPEAKER: i32 = 1;
const MIXER_SRC_DAC: i32 = 2;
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
    pub mixer: Mixer,
}

/// src/browser/speaker.js's SpeakerMixer: the volumes (linear) of the master, the PC speaker and the DAC, each
/// [both, left, right]; the master's gains (linear) and the treble and bass (dB, of 2000 Hz and 200 Hz shelves)
pub(crate) struct Mixer {
    pub volume: [[f64; 3]; 3],
    pub gain: [f64; 2],
    pub treble: [f64; 2],
    pub bass: [f64; 2],
}

impl Default for Mixer {
    fn default() -> Mixer { Mixer { volume: [[1.0; 3]; 3], gain: [1.0; 2], treble: [0.0; 2], bass: [0.0; 2] } }
}

fn decibels_to_gain(decibels: f64) -> f64 { 10f64.powf(decibels / 20.0) }

impl Mixer {
    /// One of the SB16's mixer events (src/sb16.js core_event: a, b, c)
    fn event(&mut self, kind: i32, a: f64, b: i32, c: i32) {
        match kind {
            SB16_VOLUME => {
                let source = a as i32;
                if (MIXER_SRC_MASTER..=MIXER_SRC_DAC).contains(&source) {
                    // channel: left, right, both -> [both, left, right]
                    let slot = match b { MIXER_CHANNEL_LEFT => 1, MIXER_CHANNEL_RIGHT => 2, _ => 0 };
                    self.volume[source as usize][slot] = decibels_to_gain(c as f64);
                }
            },
            SB16_GAIN_LEFT => self.gain[0] = decibels_to_gain(a),
            SB16_GAIN_RIGHT => self.gain[1] = decibels_to_gain(a),
            SB16_TREBLE_LEFT => self.treble[0] = a,
            SB16_TREBLE_RIGHT => self.treble[1] = a,
            SB16_BASS_RIGHT => self.bass[1] = a,
            _ => {},
        }
    }

    /// The net gains and filters: [master left, master right (with the gains), DAC left, DAC right, PC speaker left,
    /// PC speaker right, treble left, treble right (dB), bass left, bass right (dB)]
    fn state(&self) -> Vec<f64> {
        let net = |source: i32, channel: usize| {
            let v = &self.volume[source as usize];
            v[0] * v[1 + channel]
        };
        vec![
            net(MIXER_SRC_MASTER, 0) * self.gain[0],
            net(MIXER_SRC_MASTER, 1) * self.gain[1],
            net(MIXER_SRC_DAC, 0),
            net(MIXER_SRC_DAC, 1),
            net(MIXER_SRC_PCSPEAKER, 0),
            net(MIXER_SRC_PCSPEAKER, 1),
            self.treble[0],
            self.treble[1],
            self.bass[0],
            self.bass[1],
        ]
    }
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
            let (kind, b, c, a) = (words[6 * i], words[6 * i + 1], words[6 * i + 2], doubles[3 * i + 2]);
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
                    k => s.mixer.event(k, a, b, c),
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
    /// (virtio-snd, when there is one and it played: its stream as the DAC, as src/virtio_snd.js tells the speaker)
    pub fn sound_state(&self) -> Vec<f64> {
        let s = &self.sound;
        let snd_rate = {
            let core = self.core.borrow();
            let core = core.as_ref().unwrap();
            if core.has_snd.get() { core.snd.borrow().rate } else { 0.0 }
        };
        let tone = if s.speaker_gate && s.speaker_mode == 3 && s.speaker_reload > 0 {
            OSCILLATOR_FREQ * 1000.0 / s.speaker_reload as f64
        }
        else {
            0.0
        };
        if snd_rate > 0.0 && !s.dac_enabled {
            return vec![tone, 1.0, snd_rate];
        }
        vec![tone, s.dac_enabled as i32 as f64, s.dac_rate]
    }

    /// The SB16's next samples (src/sb16.js "dac-request-data", dac_send): the left channel's, then the right's
    /// (as many), empty when it has none
    /// (virtio-snd's samples first, when it played some)
    pub fn dac_take(&self) -> Float32Array {
        {
            let core = self.core.borrow();
            let core = core.as_ref().unwrap();
            let mut out = core.snd.borrow_mut();
            if !out.left.is_empty() {
                let n = out.left.len() as u32;
                let samples = Float32Array::new_with_length(2 * n);
                samples.subarray(0, n).copy_from(&out.left);
                samples.subarray(n, 2 * n).copy_from(&out.right);
                out.left.clear();
                out.right.clear();
                return samples;
            }
        }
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

    /// The SB16 mixer's settings for the page's WebAudio graph (src/browser/speaker.js SpeakerMixer): [master left,
    /// master right, DAC left, DAC right, PC speaker left, PC speaker right (linear gains), treble left, treble right,
    /// bass left, bass right (dB: 2000 Hz high shelf, 200 Hz low shelf)]
    pub fn mixer_state(&self) -> Vec<f64> { self.sound.mixer.state() }

    /// Whether the guest turned the PS/2 mouse on (the page may capture the pointer), and whether the VMware
    /// backdoor's pointer is absolute
    pub fn mouse_state(&self) -> Vec<u8> { vec![self.sound.mouse_enabled as u8, self.sound.vmware_absolute as u8] }
}

impl Machine {
    /// The SB16 (src/sb16.js: on unless another sound card is chosen): the core's device
    pub(crate) fn sound_setup(&mut self) {
        self.call("sb16_init", &[]);
        // (src/sb16.js on "speaker-has-initialized": the mixer's registers to their defaults, told as events)
        self.call("sb16_mixer_reset", &[]);
        self.sound.dac_rate = 22050.0;
        self.sound_present = true;
    }
}
