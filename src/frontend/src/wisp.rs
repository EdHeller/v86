// Wisp (v1) for the Rust front end, as src/browser/wisp_network.js: the guest's TCP connections (the core's TCP,
// src/rust/net_tcp.rs, ends them at the router) become streams of one WebSocket to a wisp server, which opens the real
// connections. Frames: type (1 CONNECT, 2 DATA, 3 CONTINUE, 4 CLOSE), the stream's id (u32 LE), then CONNECT: 1 (TCP),
// the port (u16 LE) and the host; DATA: the bytes; CONTINUE: how many more DATA frames the server takes (u32 LE; the
// server's first, for stream 0, is every new stream's); CLOSE: the reason. ARP, DHCP and DNS stay the core's services.

use super::{call, get, num};
use super::net::web_log;
use js_sys::{Array, Function, Reflect, Uint8Array, WebAssembly};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

const CONNECT: u8 = 1;
const DATA: u8 = 2;
const CONTINUE: u8 = 3;
const CLOSE: u8 = 4;
/// src/browser/wisp_network.js: a stream type of CONNECT, and the reason of a CLOSE the guest's side asks for
const STREAM_TCP: u8 = 1;
const CLOSE_VOLUNTARY: u8 = 2;
/// src/browser/wisp_network.js: how long after the server closed the WebSocket it is opened again (ms)
const RECONNECT_MS: i32 = 10000;

struct Stream {
    /// the core's handle of the guest's connection
    tcp: i32,
    /// how many more DATA frames the server takes; the ones it doesn't yet, in order
    congestion: u32,
    waiting: VecDeque<Vec<u8>>,
}

pub(crate) struct Wisp {
    url: String,
    socket: Option<JsValue>,
    open: bool,
    /// frames before the WebSocket is open
    pending: Vec<Vec<u8>>,
    last_stream: u32,
    /// stream 0's CONTINUE: the start of every stream's
    initial_congestion: u32,
    streams: HashMap<u32, Stream>,
    by_tcp: HashMap<i32, u32>,
    /// the core, for the guest's side of the streams
    exports: js_sys::Object,
    memory: WebAssembly::Memory,
}

pub(crate) type SharedWisp = Rc<RefCell<Wisp>>;

/// The wisp server's URL as a WebSocket's (wisp:// and wisps:// are ws:// and wss://)
fn socket_url(url: &str) -> String { url.replacen("wisps://", "wss://", 1).replacen("wisp://", "ws://", 1) }

pub(crate) fn create(url: String, exports: js_sys::Object, memory: WebAssembly::Memory) -> SharedWisp {
    let wisp = Rc::new(RefCell::new(Wisp { url, socket: None, open: false, pending: vec![], last_stream: 1, initial_congestion: 0,
        streams: HashMap::new(), by_tcp: HashMap::new(), exports, memory }));
    connect(&wisp);
    wisp
}

/// The WebSocket (again, after the server closed it)
fn connect(wisp: &SharedWisp) {
    let url = socket_url(&wisp.borrow().url);
    let constructor: Function = match get(&js_sys::global(), "WebSocket").dyn_into() {
        Ok(f) => f,
        Err(_) => return web_log("wisp: no WebSocket here"),
    };
    let socket = match Reflect::construct(&constructor, &Array::of1(&url.as_str().into())) {
        Ok(s) => s,
        Err(e) => return web_log(&format!("wisp: {}: {:?}", url, e)),
    };
    let _ = Reflect::set(&socket, &"binaryType".into(), &"arraybuffer".into());
    let on_open = {
        let wisp = wisp.clone();
        Closure::<dyn Fn()>::new(move || {
            let (socket, pending) = {
                let mut w = wisp.borrow_mut();
                w.open = true;
                (w.socket.clone(), std::mem::take(&mut w.pending))
            };
            if let Some(socket) = socket {
                for frame in pending {
                    send_raw(&socket, &frame);
                }
            }
        })
    };
    let on_message = {
        let wisp = wisp.clone();
        Closure::<dyn Fn(JsValue)>::new(move |event: JsValue| {
            let data = get(&event, "data");
            if data.is_instance_of::<js_sys::ArrayBuffer>() {
                receive(&wisp, &Uint8Array::new(&data).to_vec());
            }
        })
    };
    let on_close = {
        let wisp = wisp.clone();
        Closure::<dyn Fn()>::new(move || {
            // the streams end with it; the guest's connections are closed
            let streams: Vec<Stream> = {
                let mut w = wisp.borrow_mut();
                w.open = false;
                w.socket = None;
                w.by_tcp.clear();
                w.streams.drain().map(|(_, s)| s).collect()
            };
            for stream in streams {
                tcp_close(&wisp, stream.tcp);
            }
            let again = wisp.clone();
            let retry = Closure::once_into_js(move || connect(&again));
            if let Ok(set_timeout) = get(&js_sys::global(), "setTimeout").dyn_into::<Function>() {
                let _ = set_timeout.call2(&JsValue::NULL, &retry, &num(RECONNECT_MS as f64));
            }
        })
    };
    let _ = Reflect::set(&socket, &"onopen".into(), &on_open.into_js_value());
    let _ = Reflect::set(&socket, &"onmessage".into(), &on_message.into_js_value());
    let _ = Reflect::set(&socket, &"onclose".into(), &on_close.into_js_value());
    let mut w = wisp.borrow_mut();
    w.socket = Some(socket);
    w.open = false;
}

fn send_raw(socket: &JsValue, frame: &[u8]) {
    if let Ok(send) = get(socket, "send").dyn_into::<Function>() {
        let _ = send.call1(socket, &Uint8Array::from(frame));
    }
}

fn frame(kind: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(5 + payload.len());
    f.push(kind);
    f.extend_from_slice(&stream.to_le_bytes());
    f.extend_from_slice(payload);
    f
}

impl Wisp {
    /// A frame to the server (kept until the WebSocket is open)
    fn send(&mut self, frame: Vec<u8>) {
        match (&self.socket, self.open) {
            (Some(socket), true) => send_raw(socket, &frame),
            _ => self.pending.push(frame),
        }
    }

    /// DATA frames of a stream as far as the server takes them
    fn pump(&mut self, id: u32) {
        loop {
            let Some(stream) = self.streams.get_mut(&id) else { return };
            if stream.congestion == 0 {
                return;
            }
            let Some(data) = stream.waiting.pop_front() else { return };
            stream.congestion -= 1;
            self.send(frame(DATA, id, &data));
        }
    }
}

/// The guest opened a connection (the core's TCP_EVENT_NEW, accepted): a stream to `host`:`port`
pub(crate) fn tcp_new(wisp: &SharedWisp, tcp: i32, host: [u8; 4], port: u16) {
    let mut w = wisp.borrow_mut();
    if w.socket.is_none() {
        drop(w);
        connect(wisp);
        w = wisp.borrow_mut();
    }
    let id = w.last_stream;
    w.last_stream += 1;
    let congestion = w.initial_congestion;
    w.streams.insert(id, Stream { tcp, congestion, waiting: VecDeque::new() });
    w.by_tcp.insert(tcp, id);
    let host = format!("{}.{}.{}.{}", host[0], host[1], host[2], host[3]);
    let mut payload = vec![STREAM_TCP];
    payload.extend_from_slice(&port.to_le_bytes());
    payload.extend_from_slice(host.as_bytes());
    w.send(frame(CONNECT, id, &payload));
}

/// The guest's bytes on a connection
pub(crate) fn tcp_data(wisp: &SharedWisp, tcp: i32, data: Vec<u8>) {
    let mut w = wisp.borrow_mut();
    let Some(&id) = w.by_tcp.get(&tcp) else { return };
    if data.is_empty() {
        return;
    }
    w.streams.get_mut(&id).unwrap().waiting.push_back(data);
    w.pump(id);
}

/// The guest closed (or shut down: wisp has no half-close) a connection; or the core released it
pub(crate) fn tcp_closed(wisp: &SharedWisp, tcp: i32) {
    let mut w = wisp.borrow_mut();
    let Some(id) = w.by_tcp.remove(&tcp) else { return };
    // (what the server didn't take yet goes first)
    if let Some(mut stream) = w.streams.remove(&id) {
        let waiting: Vec<Vec<u8>> = stream.waiting.drain(..).collect();
        for data in waiting {
            w.send(frame(DATA, id, &data));
        }
    }
    w.send(frame(CLOSE, id, &[CLOSE_VOLUNTARY]));
}

pub(crate) fn tcp_handles(wisp: &SharedWisp, tcp: i32) -> bool { wisp.borrow().by_tcp.contains_key(&tcp) }

/// Bytes to the guest on a connection (net_tcp_write)
fn tcp_write(wisp: &SharedWisp, tcp: i32, data: &[u8]) {
    let (exports, memory) = { let w = wisp.borrow(); (w.exports.clone(), w.memory.clone()) };
    let at = call(&exports, "net_input", &[num(data.len() as f64)]).as_f64().unwrap_or(0.0) as u32;
    Uint8Array::new_with_byte_offset_and_length(&memory.buffer(), at, data.len() as u32).copy_from(data);
    call(&exports, "net_tcp_write", &[num(tcp as f64), num(data.len() as f64), JsValue::from_bool(true)]);
}

fn tcp_close(wisp: &SharedWisp, tcp: i32) {
    let exports = wisp.borrow().exports.clone();
    call(&exports, "net_tcp_close", &[num(tcp as f64)]);
}

/// A frame from the server
fn receive(wisp: &SharedWisp, f: &[u8]) {
    if f.len() < 5 {
        return;
    }
    let id = u32::from_le_bytes([f[1], f[2], f[3], f[4]]);
    match f[0] {
        DATA => {
            let tcp = wisp.borrow().streams.get(&id).map(|s| s.tcp);
            if let Some(tcp) = tcp {
                tcp_write(wisp, tcp, &f[5..]);
            }
        },
        CONTINUE if f.len() >= 9 => {
            let n = u32::from_le_bytes([f[5], f[6], f[7], f[8]]);
            let mut w = wisp.borrow_mut();
            if id == 0 {
                w.initial_congestion = n;
            }
            if let Some(stream) = w.streams.get_mut(&id) {
                stream.congestion = n;
                w.pump(id);
            }
        },
        CLOSE => {
            let stream = {
                let mut w = wisp.borrow_mut();
                let stream = w.streams.remove(&id);
                if let Some(s) = &stream {
                    w.by_tcp.remove(&s.tcp);
                }
                stream
            };
            if let Some(stream) = stream {
                tcp_close(wisp, stream.tcp);
            }
        },
        // (CONNECT is the client's; PROTOEXT, wisp v2's, is not answered: this is a v1 client)
        _ => {},
    }
}
