// The screen and keyboard of the Rust front end: the VGA in the core (src/rust/cpu/vga_legacy.rs) set up as
// src/vga.js does, the size it reports followed after every slice (src/vga.js sync_from_core), the text cells read
// back for the page; keys as PS/2 scan codes (set 1, as src/browser/keyboard.js sends them) into the core's
// keyboard controller (src/rust/cpu/ps2.rs).

use super::{num, Machine, VGA_MEMORY_SIZE};
use js_sys::Int32Array;
use wasm_bindgen::prelude::*;

/// struct VgaLegacy (VGA_CORE_FIELDS in src/vga.js), as 32-bit numbers
const LEGACY_SVGA_ENABLED: u32 = 0;
/// where the four planes start in struct VgaLegacy (src/vga.js VGA_CORE_MEMORY)
const VGA_CORE_MEMORY: u32 = 72 + 4096;
const LEGACY_PLANAR_MODE: u32 = 2;
const LEGACY_GRAPHICAL_MODE: u32 = 6;
const LEGACY_DIRTY_MIN: u32 = 14;
const LEGACY_DIRTY_MAX: u32 = 15;
/// struct VgaRegs (VGA_REG_FIELDS in src/vga.js)
const REG_ATTRIBUTE_MODE: u32 = 2;
const REG_COLOR_PLANE_ENABLE: u32 = 3;
const REG_COLOR_SELECT: u32 = 5;
const REG_START_ADDRESS: u32 = 27;
const REG_CRTC_MODE: u32 = 30;
/// the events for the display
const REGS_EVENTS: u32 = 32;
const EVENT_REDRAW: i32 = 1;
const EVENT_REPLOT: i32 = 2;
const EVENT_SIZE: i32 = 16;
const EVENT_LAYERS: i32 = 32;
const EVENT_MODE: i32 = 64;
const EVENT_SVGA_SIZE: i32 = 2048;
/// struct Svga (VGA_SVGA_FIELDS in src/vga.js)
const SVGA_WIDTH: u32 = 2;
const SVGA_HEIGHT: u32 = 3;
const SVGA_BPP: u32 = 4;
const SVGA_OFFSET: u32 = 6;
const SVGA_SCREEN_WIDTH: u32 = 9;
const SVGA_SCREEN_HEIGHT: u32 = 10;
const SVGA_VIRTUAL_WIDTH: u32 = 11;
const SVGA_VIRTUAL_HEIGHT: u32 = 12;
const SVGA_MAX_COLS: u32 = 14;
const SVGA_MAX_ROWS: u32 = 15;
/// then the answers of vga_update_size and the others
const SVGA_ANSWER: u32 = 17;
/// src/rust/cpu/vga_legacy.rs: the palette indices of the planar modes
const PIXEL_BUFFER_SIZE: i32 = 8 * 64 * 1024;
/// how often the vertical retrace comes (src/vga.js vblank_period: 60 Hz)
const VBLANK_MS: f64 = 1000.0 / 60.0;

thread_local! {
    /// the text screen's cells as screen_text_version last saw them, and its version
    static TEXT_SEEN: std::cell::RefCell<(Vec<i32>, u32)> = const { std::cell::RefCell::new((Vec::new(), 0)) };
}

/// What the display shows, as src/vga.js follows it
pub struct Display {
    graphical: bool,
    /// columns and rows (text), width and height (graphical)
    size: (u32, u32),
    virtual_size: (u32, u32),
    /// the RGBA buffer the core draws into (svga_allocate_dest_buffer), virtual_size large
    dest: u32,
    /// the SVGA memory (svga_allocate_memory)
    pub svga_memory: u32,
    /// screen x, screen y, buffer y, buffer width, buffer height (vga_update_layers)
    layers: Vec<[i32; 5]>,
    /// palette source off or the screen disabled: nothing shows
    blank: bool,
    plot: (i32, i32),
    redraw: (i32, i32),
    next_vblank: f64,
    /// what the last frame of a legacy mode showed (sizes, layers, blank): with nothing to replot or redraw and
    /// this the same, the screen is unchanged and the frame is not drawn again (None: draw)
    shown: Option<(u32, u32, u32, u32, bool, Vec<[i32; 5]>)>,
}

impl Display {
    /// Whether a legacy mode's frame would be the same as the last one drawn; else it is noted as drawn
    fn unchanged(&mut self) -> bool {
        let key = (self.size.0, self.size.1, self.virtual_size.0, self.virtual_size.1, self.blank, self.layers.clone());
        let idle = self.plot.0 > self.plot.1 && self.redraw.0 > self.redraw.1;
        if idle && self.shown.as_ref() == Some(&key) {
            return true;
        }
        self.shown = Some(key);
        false
    }

    pub fn new() -> Display {
        Display {
            graphical: false, size: (80, 25), virtual_size: (0, 0), dest: 0, svga_memory: 0, layers: Vec::new(),
            blank: false, plot: (i32::MAX, 0), redraw: (i32::MAX, 0), next_vblank: 0.0, shown: None,
        }
    }

    /// Into a saved state (src/frontend/src/state.rs)
    pub(crate) fn save(&self, w: &mut super::state::Writer) {
        w.u8(self.graphical as u8);
        for v in [self.size.0, self.size.1, self.virtual_size.0, self.virtual_size.1, self.dest, self.svga_memory] {
            w.u32(v);
        }
        w.u32(self.layers.len() as u32);
        for layer in &self.layers {
            for &v in layer {
                w.i32(v);
            }
        }
        w.u8(self.blank as u8);
        w.f64(self.next_vblank);
    }

    /// From a saved state (the ranges to draw: none; the restore draws everything)
    pub(crate) fn load(r: &mut super::state::Reader) -> Result<Display, String> {
        let graphical = r.u8()? != 0;
        let mut v = [0u32; 6];
        for x in v.iter_mut() {
            *x = r.u32()?;
        }
        let count = r.u32()? as usize;
        if count > 1 << 16 {
            return Err("the state's screen has too many layers".into());
        }
        let mut layers = Vec::with_capacity(count);
        for _ in 0..count {
            let mut layer = [0i32; 5];
            for x in layer.iter_mut() {
                *x = r.i32()?;
            }
            layers.push(layer);
        }
        let blank = r.u8()? != 0;
        let next_vblank = r.f64()?;
        Ok(Display {
            graphical, size: (v[0], v[1]), virtual_size: (v[2], v[3]), dest: v[4], svga_memory: v[5], layers, blank,
            plot: (i32::MAX, 0), redraw: (i32::MAX, 0), next_vblank, shown: None,
        })
    }
}

#[wasm_bindgen]
impl Machine {
    /// Whether the screen is graphical (else text)
    pub fn screen_graphical(&self) -> bool { self.display.graphical }

    /// The screen's size: columns and rows in text mode, width and height in pixels in graphical modes
    pub fn screen_size(&self) -> Vec<u32> { vec![self.display.size.0, self.display.size.1] }

    /// The text screen's rows (code page 437 as Unicode), empty in graphical modes
    pub fn screen_text(&self) -> Vec<String> {
        if self.display.graphical {
            return Vec::new();
        }
        let (cols, rows) = (self.display.size.0 as usize, self.display.size.1 as usize);
        let mut grid = vec![vec![' '; cols]; rows];
        let count = self.int("vga_text_cells", &[num(1.0), num(0.0)]) as u32;
        let cells = self.view(self.int("vga_text_cells_addr", &[]) as u32, 6 * count).to_vec();
        for cell in cells.chunks(6) {
            let (row, col, chr) = (cell[0] as usize, cell[1] as usize, cell[2] as u8);
            if row < rows && col < cols {
                grid[row][col] = if chr == 0 { ' ' } else { cp437(chr) };
            }
        }
        grid.into_iter().map(|row| row.into_iter().collect::<String>().trim_end().to_string()).collect()
    }

    /// A number that changes when the text screen does (its cells, size or mode): the page fetches screen_text only
    /// then, not on every frame
    pub fn screen_text_version(&self) -> u32 {
        let count = if self.display.graphical { 0 } else { self.int("vga_text_cells", &[num(1.0), num(0.0)]) as u32 };
        let cells = self.view(self.int("vga_text_cells_addr", &[]) as u32, 6 * count);
        let mut key = vec![0i32; cells.length() as usize];
        cells.copy_to(&mut key);
        key.extend_from_slice(&[self.display.size.0 as i32, self.display.size.1 as i32, self.display.graphical as i32]);
        TEXT_SEEN.with(|seen| {
            let mut seen = seen.borrow_mut();
            if seen.0 != key {
                seen.0 = key;
                seen.1 = seen.1.wrapping_add(1);
            }
            seen.1
        })
    }

    /// The whole picture drawn again at the next render_frame (after the page lost its canvas, for example)
    pub fn screen_refresh(&mut self) {
        self.display.shown = None;
        self.complete_replot();
    }

    /// The buffer the core draws into, virtual width * virtual height RGBA pixels (screen_virtual_size), as the
    /// last render_frame left it: the layers show parts of it (for tests)
    pub fn screen_buffer(&self) -> Vec<u8> {
        let (vw, vh) = self.display.virtual_size;
        if self.display.dest == 0 {
            return Vec::new();
        }
        js_sys::Uint8Array::new_with_byte_offset_and_length(&self.memory(), self.display.dest, 4 * vw * vh).to_vec()
    }

    /// The width and height of screen_buffer
    pub fn screen_virtual_size(&self) -> Vec<u32> { vec![self.display.virtual_size.0, self.display.virtual_size.1] }

    /// Where the SVGA memory is in the core's memory (for tests)
    pub fn svga_memory_addr(&self) -> u32 { self.display.svga_memory }

    /// The graphical screen as RGBA bytes, width * height * 4 (screen_size), drawn from the VGA's memory as
    /// src/vga.js screen_fill_buffer does; empty in text mode
    pub fn render_frame(&mut self) -> Vec<u8> {
        if !self.display.graphical || self.display.dest == 0 {
            return Vec::new();
        }
        let (width, height) = self.display.size;
        let svga = self.view(self.int("get_svga_addr", &[]) as u32, SVGA_ANSWER).to_vec();
        let legacy = self.view(self.int("get_vga_legacy_addr", &[]) as u32, 8).to_vec();
        let regs = self.view(self.int("get_vga_regs_addr", &[]) as u32, REGS_EVENTS).to_vec();
        let dest = self.display.dest as f64;
        let layers = if legacy[LEGACY_SVGA_ENABLED as usize] != 0 {
            self.display.shown = None;
            let (bpp, offset) = (svga[SVGA_BPP as usize], svga[SVGA_OFFSET as usize]);
            if bpp == 8 {
                let end = (width * height).min(VGA_MEMORY_SIZE.saturating_sub(offset as u32));
                if end > 0 {
                    self.call("vga_svga8_fill", &[num(dest), num(self.display.svga_memory as f64), num(offset as f64), num(end as f64)]);
                }
            }
            else {
                self.call("svga_fill_pixel_buffer", &[num(bpp as f64), num(offset as f64)]);
            }
            vec![[0, 0, 0, width as i32, height as i32]]
        }
        else {
            if self.display.unchanged() {
                return Vec::new();
            }
            let d = &mut self.display;
            let (vw, vh) = (d.virtual_size.0 as i32, d.virtual_size.1 as i32);
            let start = d.plot.0 & !0xF;
            let end = (d.plot.1 | 0xF).min(PIXEL_BUFFER_SIZE - 1);
            let (rstart, rend) = (d.redraw.0, d.redraw.1.min(PIXEL_BUFFER_SIZE - 1).min(vw * vh - 1));
            d.plot = (i32::MAX, 0);
            d.redraw = (i32::MAX, 0);
            let attribute_mode = regs[REG_ATTRIBUTE_MODE as usize];
            if end >= start {
                let shift = self.int("vga_addr_shift_count", &[]);
                self.call("vga_replot", &[num(start as f64), num(end as f64), num(shift as f64),
                    num((!regs[REG_CRTC_MODE as usize] & 3) as f64), num((legacy[LEGACY_PLANAR_MODE as usize] & 0x60) as f64),
                    JsValue::from_bool(attribute_mode & 0x40 != 0), num(vw as f64), num(regs[REG_START_ADDRESS as usize] as f64)]);
            }
            if rend >= rstart {
                let (mut mask, mut colorset) = (0xFF, 0);
                let color_select = regs[REG_COLOR_SELECT as usize];
                if attribute_mode & 0x80 != 0 {
                    mask &= 0xCF;
                    colorset |= color_select << 4 & 0x30;
                }
                let eight_bit = attribute_mode & 0x40 != 0;
                if !eight_bit {
                    mask &= 0x3F;
                    colorset |= color_select << 4 & 0xC0;
                }
                self.call("vga_redraw", &[num(rstart as f64), num(rend as f64), num(dest), num(mask as f64), num(colorset as f64),
                    JsValue::from_bool(eight_bit), num(regs[REG_COLOR_PLANE_ENABLE as usize] as f64)]);
            }
            if self.display.blank { Vec::new() } else { self.display.layers.clone() }
        };

        // the layers from the buffer onto the screen
        let (vw, vh) = self.display.virtual_size;
        let source = js_sys::Uint8Array::new_with_byte_offset_and_length(&self.memory(), self.display.dest, 4 * vw * vh).to_vec();
        let mut frame = vec![0u8; (4 * width * height) as usize];
        // (as the page's putImageData(image, screen_x, screen_y - buffer_y, 0, buffer_y, buffer_width, buffer_height):
        // the parts off the screen are clipped, a layer can start left of it when the picture is panned)
        for [screen_x, screen_y, buffer_y, buffer_width, buffer_height] in layers {
            let first = 0.max(-screen_x);
            let last = buffer_width.min(vw as i32).min(width as i32 - screen_x);
            if last <= first {
                continue;
            }
            let columns = (last - first) as usize;
            for row in 0..buffer_height {
                let (to_y, from_y) = (screen_y + row, buffer_y + row);
                if to_y < 0 || from_y < 0 || to_y >= height as i32 || from_y >= vh as i32 {
                    continue;
                }
                let from = 4 * (from_y as usize * vw as usize + first as usize);
                let to = 4 * (to_y as usize * width as usize + (screen_x + first) as usize);
                frame[to..to + 4 * columns].copy_from_slice(&source[from..from + 4 * columns]);
            }
        }
        for alpha in frame.iter_mut().skip(3).step_by(4) {
            *alpha = 0xFF;
        }
        frame
    }
}

/// The screen's WebGPU renderer (src/frontend/src/gpu.rs), made by the page for its canvas: Machine.gpu_draw draws
/// with it in place of render_frame and putImageData
#[wasm_bindgen]
pub struct GpuScreen(super::gpu::Gpu);

#[wasm_bindgen]
impl GpuScreen {
    /// WebGPU on the canvas (which must have no 2D context), or an error saying why not
    /// (offscreen: into a texture of its own, for tests in headless browsers, which can't present a WebGPU canvas)
    pub async fn create(canvas: JsValue, offscreen: bool) -> Result<GpuScreen, JsValue> {
        Ok(GpuScreen(super::gpu::Gpu::new(&canvas, offscreen).await?))
    }

    /// The picture drawn last (call right after Machine.gpu_draw), RGBA: a promise of a Uint8Array (for tests)
    pub fn read_back(&self) -> Result<js_sys::Promise, JsValue> { self.0.read_back() }
}

#[wasm_bindgen]
impl Machine {
    /// The graphical screen drawn on the canvas with WebGPU: false in text mode (nothing drawn)
    pub fn gpu_draw(&mut self, screen: &mut GpuScreen, canvas: JsValue) -> Result<bool, JsValue> {
        if !self.display.graphical || self.display.dest == 0 {
            return Ok(false);
        }
        let size = self.display.size;
        let legacy_at = self.int("get_vga_legacy_addr", &[]) as u32;
        let legacy = self.view(legacy_at, 8).to_vec();
        if legacy[LEGACY_SVGA_ENABLED as usize] != 0 {
            let frame = self.render_frame();
            if !frame.is_empty() {
                screen.0.draw_pixels(&canvas, size, &frame)?;
            }
            return Ok(true);
        }
        let regs = self.view(self.int("get_vga_regs_addr", &[]) as u32, REGS_EVENTS).to_vec();
        let attribute_mode = regs[REG_ATTRIBUTE_MODE as usize];
        let color_select = regs[REG_COLOR_SELECT as usize];
        let (mut mask, mut colorset) = (0xFF, 0);
        if attribute_mode & 0x80 != 0 {
            mask &= 0xCF;
            colorset |= color_select << 4 & 0x30;
        }
        let eight_bit = attribute_mode & 0x40 != 0;
        if !eight_bit {
            mask &= 0x3F;
            colorset |= color_select << 4 & 0xC0;
        }
        if self.display.unchanged() {
            return Ok(true);
        }
        let d = &mut self.display;
        // (the whole picture is drawn every time: the CPU's ranges to replot and redraw are not needed)
        d.plot = (i32::MAX, 0);
        d.redraw = (i32::MAX, 0);
        let l = super::gpu::Legacy {
            addr_shift: 0,
            addr_substitution: (!regs[REG_CRTC_MODE as usize] & 3) as u32,
            shift_mode: (legacy[LEGACY_PLANAR_MODE as usize] & 0x60) as u32,
            pel_width: eight_bit as u32,
            virtual_width: d.virtual_size.0,
            virtual_height: d.virtual_size.1,
            start_address: regs[REG_START_ADDRESS as usize] as u32,
            mask: mask as u32,
            colorset: colorset as u32,
            eight_bit: eight_bit as u32,
            color_plane_enable: regs[REG_COLOR_PLANE_ENABLE as usize] as u32,
        };
        let layers = if d.blank { Vec::new() } else { d.layers.clone() };
        let l = super::gpu::Legacy { addr_shift: self.int("vga_addr_shift_count", &[]) as u32, ..l };
        let memory = self.memory();
        let planes = js_sys::Uint8Array::new_with_byte_offset_and_length(&memory, legacy_at + VGA_CORE_MEMORY, 4 * 64 * 1024);
        let mut palette = vec![0u32; 256 + 16];
        js_sys::Uint32Array::new_with_byte_offset_and_length(&memory, self.int("vga_palette_addr", &[]) as u32, 256).copy_to(&mut palette[..256]);
        let dac_map = js_sys::Uint8Array::new_with_byte_offset_and_length(&memory, self.int("vga_dac_map_addr", &[]) as u32, 16).to_vec();
        for (i, b) in dac_map.iter().enumerate() {
            palette[256 + i] = *b as u32;
        }
        screen.0.draw_legacy(&canvas, size, &planes, &palette, &layers, &l)?;
        Ok(true)
    }
}

impl Machine {
    fn int(&self, name: &str, args: &[JsValue]) -> i32 { self.call(name, args).as_f64().unwrap_or(0.0) as i32 }

    fn view(&self, at: u32, length: u32) -> Int32Array { Int32Array::new_with_byte_offset_and_length(&self.memory(), at, length) }

    /// What the VGA's register writes changed for the display (src/vga.js sync_from_core), and its vertical
    /// retrace (src/vga.js on_vblank)
    pub(crate) fn sync_screen(&mut self) {
        let now = super::microtick();
        if now >= self.display.next_vblank {
            self.display.next_vblank = now + VBLANK_MS;
            if super::truthy(&self.call("vga_vertical_retrace", &[])) {
                self.update_layers();
            }
        }

        let regs_at = self.int("get_vga_regs_addr", &[]) as u32;
        let events_view = self.view(regs_at + 4 * REGS_EVENTS, 1);
        let events = events_view.get_index(0);
        if events != 0 {
            events_view.set_index(0, 0);
            let svga_at = self.int("get_svga_addr", &[]) as u32;
            if events & EVENT_MODE != 0 {
                let legacy = self.view(self.int("get_vga_legacy_addr", &[]) as u32, 8);
                self.display.graphical = legacy.get_index(LEGACY_GRAPHICAL_MODE) != 0;
            }
            if events & EVENT_SVGA_SIZE != 0 {
                let s = self.view(svga_at, SVGA_ANSWER).to_vec();
                let (w, h) = (s[SVGA_WIDTH as usize], s[SVGA_HEIGHT as usize]);
                self.display.graphical = true;
                self.set_size_graphical(w, h, w, h);
            }
            if events & EVENT_SIZE != 0 {
                let kind = self.int("vga_update_size", &[]);
                let svga = self.view(svga_at, SVGA_ANSWER + 8);
                let a = svga.to_vec()[SVGA_ANSWER as usize..].to_vec();
                if kind == 1 {
                    self.display.graphical = false;
                    svga.set_index(SVGA_MAX_COLS, a[0]);
                    svga.set_index(SVGA_MAX_ROWS, a[1]);
                    self.display.size = (a[0] as u32, a[1] as u32);
                }
                else if kind == 2 {
                    self.display.graphical = true;
                    self.set_size_graphical(a[0], a[1], a[2], a[3]);
                    if super::truthy(&self.call("vga_vertical_retrace", &[])) {
                        self.update_layers();
                    }
                    self.update_layers();
                }
            }
            if events & EVENT_LAYERS != 0 {
                self.update_layers();
            }
            if events & EVENT_REPLOT != 0 {
                self.complete_replot();
            }
            else if events & EVENT_REDRAW != 0 {
                self.complete_redraw();
            }
        }

        // the planes' bytes written since
        let legacy = self.view(self.int("get_vga_legacy_addr", &[]) as u32, 16);
        let (min, max) = (legacy.get_index(LEGACY_DIRTY_MIN), legacy.get_index(LEGACY_DIRTY_MAX));
        if max >= min {
            legacy.set_index(LEGACY_DIRTY_MIN, i32::MAX);
            legacy.set_index(LEGACY_DIRTY_MAX, -1);
            let crtc_mode = self.view(regs_at, REGS_EVENTS).get_index(REG_CRTC_MODE);
            if crtc_mode & 3 == 3 {
                let from = self.int("vga_addr_to_pixel", &[num(min as f64)]);
                let to = self.int("vga_addr_to_pixel", &[num(max as f64)]) + 7;
                self.partial_replot(from, to);
            }
            else {
                self.partial_replot(0, PIXEL_BUFFER_SIZE);
            }
        }
    }

    fn set_size_graphical(&mut self, width: i32, height: i32, virtual_width: i32, virtual_height: i32) {
        let (vw, vh) = (virtual_width.max(1) as u32, virtual_height.max(1) as u32);
        let d = &self.display;
        if d.size == (width as u32, height as u32) && d.virtual_size == (vw, vh) && d.dest != 0 {
            return;
        }
        self.display.size = (width as u32, height as u32);
        self.display.virtual_size = (vw, vh);
        let svga = self.view(self.int("get_svga_addr", &[]) as u32, SVGA_ANSWER);
        svga.set_index(SVGA_SCREEN_WIDTH, width);
        svga.set_index(SVGA_SCREEN_HEIGHT, height);
        svga.set_index(SVGA_VIRTUAL_WIDTH, vw as i32);
        svga.set_index(SVGA_VIRTUAL_HEIGHT, vh as i32);
        self.display.dest = self.int("svga_allocate_dest_buffer", &[num((vw * vh) as f64)]) as u32;
        self.call("svga_mark_dirty", &[]);
    }

    fn update_layers(&mut self) {
        let count = self.int("vga_update_layers", &[]);
        if count == -2 {
            return;
        }
        self.display.layers.clear();
        self.display.blank = count == -3;
        if count < 0 {
            return;
        }
        let numbers = self.view(self.int("vga_layers_addr", &[]) as u32, 5 * count as u32).to_vec();
        for l in numbers.chunks(5) {
            self.display.layers.push([l[0], l[1], l[2], l[3], l[4]]);
        }
    }

    pub(crate) fn complete_redraw(&mut self) {
        if !self.display.graphical {
            return;
        }
        let legacy = self.view(self.int("get_vga_legacy_addr", &[]) as u32, 8);
        if legacy.get_index(LEGACY_SVGA_ENABLED) != 0 {
            self.call("svga_mark_dirty", &[]);
        }
        else {
            self.display.redraw = (0, PIXEL_BUFFER_SIZE);
        }
    }

    pub(crate) fn complete_replot(&mut self) {
        let legacy = self.view(self.int("get_vga_legacy_addr", &[]) as u32, 8);
        if !self.display.graphical || legacy.get_index(LEGACY_SVGA_ENABLED) != 0 {
            return;
        }
        self.display.plot = (0, PIXEL_BUFFER_SIZE);
        self.complete_redraw();
    }

    fn partial_replot(&mut self, min: i32, max: i32) {
        let d = &mut self.display;
        d.plot = (d.plot.0.min(min), d.plot.1.max(max));
        d.redraw = (d.redraw.0.min(min), d.redraw.1.max(max));
    }
}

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
    if b == 8 {
        return Some((0x0E, false)); // backspace (a phone keyboard's deleteContentBackward, in the typing queue)
    }
    if let Some(i) = LOWER.iter().position(|&x| x == b) {
        return Some((CODES[i], false));
    }
    UPPER.iter().position(|&x| x == b).map(|i| (CODES[i], true))
}

pub const LEFT_SHIFT: u8 = 0x2A;
