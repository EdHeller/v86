// The graphical screen drawn with WebGPU (opt in: the V86 option webgpu, the page's ?webgpu=1). In the VGA's
// legacy graphics modes (TempleOS's 640x480 16 colours, mode 13h, CGA, ...) a fragment shader does all of what
// the core's vga_replot and vga_redraw do on the CPU (src/rust/cpu/vga_legacy.rs): the planes to palette indices,
// the attribute controller's and the DAC's palettes to colours, and the screen's layers (start address, panning,
// split line) onto the canvas. The planes go up from the core's memory each frame (256 KB, no copy on the host).
// Other modes (the VBE frame buffers) are drawn by render_frame on the CPU as before and go up as pixels.
//
// WebGPU is reached through js_sys::Reflect (no web-sys): navigator.gpu, the device, the canvas's context.

use super::{get, num};
use js_sys::{Array, Object, Reflect, Uint32Array, Uint8Array};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

/// the layers the shader takes (the page's screen has 1 to 3: the picture, a split line's lower part, panning)
pub const MAX_LAYERS: usize = 8;
const PLANES_SIZE: u32 = 4 * 64 * 1024;
/// the DAC's 256 colours then the attribute controller's 16 entries
const PALETTE_WORDS: u32 = 256 + 16;

/// what the shader needs to draw a legacy mode, beside the planes and palettes
#[derive(Default, Clone, Copy)]
pub struct Legacy {
    pub addr_shift: u32,
    pub addr_substitution: u32,
    pub shift_mode: u32,
    pub pel_width: u32,
    pub virtual_width: u32,
    pub virtual_height: u32,
    pub start_address: u32,
    pub mask: u32,
    pub colorset: u32,
    pub eight_bit: u32,
    pub color_plane_enable: u32,
}

const SHADER: &str = r#"
struct Params {
    width: u32, height: u32, mode: u32, layer_count: u32,
    addr_shift: u32, addr_substitution: u32, shift_mode: u32, pel_width: u32,
    vw: u32, vh: u32, start_address: u32, mask: u32,
    colorset: u32, eight_bit: u32, color_plane_enable: u32, pad: u32,
};
@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var<storage, read> planes: array<u32>;
@group(0) @binding(2) var<storage, read> palette: array<u32>;
// two per layer: (screen_x, screen_y, buffer_y, buffer_width), (buffer_height, -, -, -)
@group(0) @binding(3) var<storage, read> layers: array<vec4<i32>>;
// mode 1: the frame as RGBA bytes
@group(0) @binding(4) var<storage, read> frame: array<u32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let xy = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
}

fn plane(n: u32, addr: u32) -> u32 {
    if (addr >= 65536u) { return 0u; }
    let i = n * 65536u + addr;
    return (planes[i >> 2u] >> ((i & 3u) * 8u)) & 0xFFu;
}

// src/rust/cpu/vga_legacy.rs vga_replot's shift_loads[i] for the bytes of the four planes
fn shift_load(b: vec4<u32>, i: u32) -> u32 {
    if (p.shift_mode == 0u) {
        let bit = 7u - i;
        return ((b.x >> bit) & 1u) | (((b.y >> bit) & 1u) << 1u) | (((b.z >> bit) & 1u) << 2u) | (((b.w >> bit) & 1u) << 3u);
    }
    if (p.shift_mode == 0x20u) {
        // packed: pixels 0-3 from planes 0 and 2, 4-7 from planes 1 and 3
        let lo = select(b.x, b.y, i >= 4u);
        let hi = select(b.z, b.w, i >= 4u);
        let s = 6u - 2u * (i & 3u);
        return ((lo >> s) & 3u) | (((hi >> s) & 3u) << 2u);
    }
    let byte = b[i >> 1u];
    return select(byte >> 4u, byte, (i & 1u) == 1u) & 0xFu;
}

fn legacy_pixel(pixel: u32) -> u32 {
    let group = select(8u, 4u, p.pel_width != 0u);
    let q = pixel - pixel % group;
    let k = pixel - q;
    var addr = q >> p.addr_shift;
    if (p.addr_substitution != 0u) {
        let width = max(p.vw, 1u);
        var row = q / width;
        let col = q - width * row;
        if (p.addr_substitution == 1u) { addr = (row & 1u) << 13u; row = row >> 1u; }
        else if (p.addr_substitution == 2u) { addr = (row & 1u) << 14u; row = row >> 1u; }
        else { addr = (row & 3u) << 13u; row = row >> 2u; }
        addr = addr | (((row * width + col) >> p.addr_shift) + p.start_address);
    }
    let b = vec4<u32>(plane(0u, addr), plane(1u, addr), plane(2u, addr), plane(3u, addr));
    var index: u32;
    if (p.pel_width != 0u) { index = (shift_load(b, 2u * k) << 4u) | shift_load(b, 2u * k + 1u); }
    else { index = shift_load(b, k); }
    var color256: u32;
    if (p.eight_bit != 0u) { color256 = (index & p.mask) | p.colorset; }
    else { color256 = (palette[256u + (index & p.color_plane_enable & 0xFu)] & p.mask) | p.colorset; }
    return palette[color256 & 0xFFu];
}

@fragment
fn fs(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let x = i32(position.x);
    let y = i32(position.y);
    if (p.mode == 1u) {
        let c = frame[u32(y) * p.width + u32(x)];
        return vec4<f32>(f32(c & 0xFFu), f32((c >> 8u) & 0xFFu), f32((c >> 16u) & 0xFFu), 255.0) / 255.0;
    }
    // the last layer that covers the pixel (the page drew them in order)
    var found = false;
    var pixel = 0u;
    for (var l = 0u; l < p.layer_count; l++) {
        let a = layers[2u * l];
        let h = layers[2u * l + 1u].x;
        let bx = x - a.x;
        let row = y - a.y;
        let by = a.z + row;
        if (bx >= 0 && bx < min(a.w, i32(p.vw)) && row >= 0 && row < h && by >= 0 && by < i32(p.vh)) {
            found = true;
            pixel = u32(by) * p.vw + u32(bx);
        }
    }
    if (!found) { return vec4<f32>(0.0, 0.0, 0.0, 1.0); }
    let c = legacy_pixel(pixel);
    return vec4<f32>(f32((c >> 16u) & 0xFFu), f32((c >> 8u) & 0xFFu), f32(c & 0xFFu), 255.0) / 255.0;
}
"#;

fn call(object: &JsValue, name: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
    let f: js_sys::Function = get(object, name).dyn_into().map_err(|_| JsValue::from_str(&format!("WebGPU: no {}", name)))?;
    f.apply(object, &args.iter().collect::<Array>())
}

fn obj(fields: &[(&str, JsValue)]) -> JsValue {
    let o = Object::new();
    for (k, v) in fields {
        let _ = Reflect::set(&o, &JsValue::from_str(k), v);
    }
    o.into()
}

fn arr(items: &[JsValue]) -> JsValue { items.iter().collect::<Array>().into() }

// GPUBufferUsage, GPUShaderStage
const USAGE_COPY_DST: f64 = 0x8 as f64;
const USAGE_UNIFORM: f64 = 0x40 as f64;
const USAGE_STORAGE: f64 = 0x80 as f64;
const USAGE_MAP_READ: f64 = 0x1 as f64;
// GPUTextureUsage
const TEXTURE_COPY_SRC: f64 = 0x1 as f64;
const TEXTURE_RENDER_ATTACHMENT: f64 = 0x10 as f64;

pub struct Gpu {
    /// drawing into `texture` instead of the canvas (tests)
    offscreen: bool,
    texture: JsValue,
    /// (kept: the WebGPU instance and adapter, which the device needs alive)
    _gpu: JsValue,
    _adapter: JsValue,
    format: JsValue,
    device: JsValue,
    queue: JsValue,
    context: JsValue,
    pipeline: JsValue,
    params: JsValue,
    planes: JsValue,
    palette: JsValue,
    layers: JsValue,
    frame: JsValue,
    frame_size: u32,
    bind_group: JsValue,
    size: (u32, u32),
}

impl Gpu {
    /// WebGPU on `canvas`, or why not. `offscreen` (for tests, where a canvas can't be presented: headless
    /// browsers): into a texture of its own, read with read_back, the canvas left alone
    pub async fn new(canvas: &JsValue, offscreen: bool) -> Result<Gpu, JsValue> {
        let gpu = get(&get(&js_sys::global(), "navigator"), "gpu");
        if gpu.is_undefined() {
            return Err("no WebGPU (navigator.gpu)".into());
        }
        let adapter = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::from(call(&gpu, "requestAdapter", &[])?)).await?;
        if adapter.is_null() || adapter.is_undefined() {
            return Err("no WebGPU adapter".into());
        }
        let device = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::from(call(&adapter, "requestDevice", &[])?)).await?;
        let queue = get(&device, "queue");
        // (why the device stopped working, on the console)
        let lost = Closure::<dyn FnMut(JsValue)>::new(|info: JsValue| {
            super::console_error(&format!("WebGPU device lost: {:?} {:?}", get(&info, "reason"), get(&info, "message")));
        });
        let _ = js_sys::Promise::from(get(&device, "lost")).then(&lost);
        lost.forget();
        let error = Closure::<dyn FnMut(JsValue)>::new(|event: JsValue| {
            super::console_error(&format!("WebGPU error: {:?}", get(&get(&event, "error"), "message")));
        });
        call(&device, "addEventListener", &["uncapturederror".into(), error.as_ref().clone()])?;
        error.forget();
        let (context, format) = if offscreen {
            (JsValue::NULL, JsValue::from_str("rgba8unorm"))
        }
        else {
            let context = call(canvas, "getContext", &["webgpu".into()])?;
            if context.is_null() {
                return Err("the canvas has another context".into());
            }
            let format = call(&gpu, "getPreferredCanvasFormat", &[])?;
            // (COPY_SRC: read_back, for tests)
            call(&context, "configure", &[obj(&[("device", device.clone()), ("format", format.clone()), ("alphaMode", "opaque".into()),
                ("usage", num(TEXTURE_RENDER_ATTACHMENT + TEXTURE_COPY_SRC))])])?;
            (context, format)
        };

        let module = call(&device, "createShaderModule", &[obj(&[("code", SHADER.into())])])?;
        let pipeline = call(&device, "createRenderPipeline", &[obj(&[
            ("layout", "auto".into()),
            ("vertex", obj(&[("module", module.clone()), ("entryPoint", "vs".into())])),
            ("fragment", obj(&[("module", module), ("entryPoint", "fs".into()), ("targets", arr(&[obj(&[("format", format.clone())])]))])),
            ("primitive", obj(&[("topology", "triangle-list".into())])),
        ])])?;
        let buffer = |size: u32, usage: f64| call(&device, "createBuffer", &[obj(&[("size", num(size as f64)), ("usage", num(usage))])]);
        let params = buffer(64, USAGE_UNIFORM + USAGE_COPY_DST)?;
        let planes = buffer(PLANES_SIZE, USAGE_STORAGE + USAGE_COPY_DST)?;
        let palette = buffer(4 * PALETTE_WORDS, USAGE_STORAGE + USAGE_COPY_DST)?;
        let layers = buffer(32 * MAX_LAYERS as u32, USAGE_STORAGE + USAGE_COPY_DST)?;
        let frame = buffer(16, USAGE_STORAGE + USAGE_COPY_DST)?;
        let mut g = Gpu {
            format,
            offscreen,
            texture: JsValue::UNDEFINED,
            _gpu: gpu.clone(),
            _adapter: adapter.clone(),
            device, queue, context, pipeline, params, planes, palette, layers, frame, frame_size: 16,
            bind_group: JsValue::UNDEFINED, size: (0, 0),
        };
        g.bind()?;
        Ok(g)
    }

    fn bind(&mut self) -> Result<(), JsValue> {
        let entry = |binding: u32, buffer: &JsValue| obj(&[("binding", num(binding as f64)), ("resource", obj(&[("buffer", buffer.clone())]))]);
        let layout = call(&self.pipeline, "getBindGroupLayout", &[num(0.0)])?;
        self.bind_group = call(&self.device, "createBindGroup", &[obj(&[
            ("layout", layout),
            ("entries", arr(&[entry(0, &self.params), entry(1, &self.planes), entry(2, &self.palette), entry(3, &self.layers), entry(4, &self.frame)])),
        ])])?;
        Ok(())
    }

    fn write(&self, buffer: &JsValue, data: &JsValue) -> Result<(), JsValue> {
        call(&self.queue, "writeBuffer", &[buffer.clone(), num(0.0), data.clone()]).map(|_| ())
    }

    fn params(&self, width: u32, height: u32, mode: u32, layer_count: u32, l: &Legacy) -> Result<(), JsValue> {
        let words = [
            width, height, mode, layer_count, l.addr_shift, l.addr_substitution, l.shift_mode, l.pel_width,
            l.virtual_width, l.virtual_height, l.start_address, l.mask, l.colorset, l.eight_bit, l.color_plane_enable, 0,
        ];
        self.write(&self.params, &Uint32Array::from(&words[..]).into())
    }

    fn canvas_size(&mut self, canvas: &JsValue, width: u32, height: u32) {
        if self.size != (width, height) {
            self.size = (width, height);
            if self.offscreen {
                let size = obj(&[("width", num(width.max(1) as f64)), ("height", num(height.max(1) as f64))]);
                self.texture = call(&self.device, "createTexture", &[obj(&[("size", size), ("format", self.format.clone()),
                    ("usage", num(TEXTURE_RENDER_ATTACHMENT + TEXTURE_COPY_SRC))])]).unwrap_or(JsValue::UNDEFINED);
                return;
            }
            let _ = Reflect::set(canvas, &"width".into(), &num(width as f64));
            let _ = Reflect::set(canvas, &"height".into(), &num(height as f64));
        }
    }

    fn current_texture(&self) -> Result<JsValue, JsValue> {
        if self.offscreen { Ok(self.texture.clone()) } else { call(&self.context, "getCurrentTexture", &[]) }
    }

    fn draw(&self) -> Result<(), JsValue> {
        let texture = self.current_texture()?;
        let view = call(&texture, "createView", &[])?;
        let encoder = call(&self.device, "createCommandEncoder", &[])?;
        let pass = call(&encoder, "beginRenderPass", &[obj(&[("colorAttachments", arr(&[obj(&[
            ("view", view), ("loadOp", "clear".into()), ("storeOp", "store".into()),
            ("clearValue", obj(&[("r", num(0.0)), ("g", num(0.0)), ("b", num(0.0)), ("a", num(1.0))])),
        ])]))])])?;
        call(&pass, "setPipeline", &[self.pipeline.clone()])?;
        call(&pass, "setBindGroup", &[num(0.0), self.bind_group.clone()])?;
        call(&pass, "draw", &[num(3.0)])?;
        call(&pass, "end", &[])?;
        let commands = call(&encoder, "finish", &[])?;
        call(&self.queue, "submit", &[arr(&[commands])])?;
        Ok(())
    }

    /// A legacy mode: the planes (`planes`, a view of the core's memory), the palettes, the layers
    pub fn draw_legacy(&mut self, canvas: &JsValue, size: (u32, u32), planes: &Uint8Array, palette: &[u32], layers: &[[i32; 5]], l: &Legacy) -> Result<(), JsValue> {
        self.canvas_size(canvas, size.0, size.1);
        self.write(&self.planes, &planes.clone().into())?;
        self.write(&self.palette, &Uint32Array::from(palette).into())?;
        let count = layers.len().min(MAX_LAYERS);
        let mut words = vec![0i32; 8 * MAX_LAYERS];
        for (i, [sx, sy, by, bw, bh]) in layers.iter().take(count).enumerate() {
            words[8 * i..8 * i + 5].copy_from_slice(&[*sx, *sy, *by, *bw, *bh]);
        }
        self.write(&self.layers, &js_sys::Int32Array::from(&words[..]).into())?;
        self.params(size.0, size.1, 0, count as u32, l)?;
        self.draw()
    }

    /// Any other mode: its pixels, RGBA (render_frame's)
    pub fn draw_pixels(&mut self, canvas: &JsValue, size: (u32, u32), pixels: &[u8]) -> Result<(), JsValue> {
        self.canvas_size(canvas, size.0, size.1);
        let bytes = (pixels.len() as u32).max(16);
        if bytes > self.frame_size {
            call(&self.frame, "destroy", &[])?;
            self.frame = call(&self.device, "createBuffer", &[obj(&[("size", num(bytes as f64)), ("usage", num(USAGE_STORAGE + USAGE_COPY_DST))])])?;
            self.frame_size = bytes;
            self.bind()?;
        }
        if !pixels.is_empty() {
            self.write(&self.frame, &Uint8Array::from(pixels).into())?;
        }
        self.params(size.0, size.1, 1, 0, &Legacy::default())?;
        self.draw()
    }

    /// The canvas's current picture (after a draw, in the same task) as RGBA bytes, for tests: a promise
    pub fn read_back(&self) -> Result<js_sys::Promise, JsValue> {
        let (width, height) = self.size;
        let row = (4 * width + 255) & !255;
        let buffer = call(&self.device, "createBuffer", &[obj(&[("size", num((row * height.max(1)) as f64)), ("usage", num(USAGE_MAP_READ + USAGE_COPY_DST))])])?;
        let texture = self.current_texture()?;
        let encoder = call(&self.device, "createCommandEncoder", &[])?;
        call(&encoder, "copyTextureToBuffer", &[
            obj(&[("texture", texture)]),
            obj(&[("buffer", buffer.clone()), ("bytesPerRow", num(row as f64))]),
            obj(&[("width", num(width as f64)), ("height", num(height as f64))]),
        ])?;
        let commands = call(&encoder, "finish", &[])?;
        call(&self.queue, "submit", &[arr(&[commands])])?;
        let mapped = js_sys::Promise::from(call(&buffer, "mapAsync", &[num(1.0)])?);
        let bgra = self.format.as_string().as_deref() == Some("bgra8unorm");
        Ok(wasm_bindgen_futures::future_to_promise(async move {
            wasm_bindgen_futures::JsFuture::from(mapped).await?;
            let data = Uint8Array::new(&call(&buffer, "getMappedRange", &[])?).to_vec();
            let mut out = vec![0u8; (4 * width * height) as usize];
            for y in 0..height as usize {
                for x in 0..width as usize {
                    let (i, o) = (y * row as usize + 4 * x, 4 * (y * width as usize + x));
                    let px = &data[i..i + 4];
                    out[o..o + 4].copy_from_slice(&if bgra { [px[2], px[1], px[0], px[3]] } else { [px[0], px[1], px[2], px[3]] });
                }
            }
            call(&buffer, "unmap", &[])?;
            Ok(Uint8Array::from(&out[..]).into())
        }))
    }
}
