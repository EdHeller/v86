// The network of the Rust front end: the NE2000 card is the core's (src/rust/cpu/ne2k.rs); its frames go to the
// core's network services (src/rust/net.rs: ARP and ping of the router, DHCP, NTP, static DNS, the UDP echo
// port), as src/browser/fake_network.js passes them, and their replies back to the card. A frame the services do not
// answer (TCP, other hosts) is kept for the page (take_net_frames), which can relay it; net_receive puts a frame
// from outside on the wire.

use super::{call, get, num, Core, Machine};
use js_sys::{Array, Function, Object, Promise, Reflect, Uint8Array, WebAssembly};
use std::collections::HashMap;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

/// src/browser/fetch_network.js's defaults: the router's MAC and IPv4 address, the guest's
const ROUTER_MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x01, 0x02, 0x03];
const ROUTER_IP: [u8; 4] = [192, 168, 86, 1];
const VM_IP: [u8; 4] = [192, 168, 86, 100];
/// src/rust/net.rs net_handle: no reply (the frame is not the services'); a DNS question for DNS over HTTPS
const NET_NONE: i32 = 0;
const NET_DOH: i32 = -2;
/// src/browser/fake_network.js DEFAULT_DOH_SERVER
const DEFAULT_DOH_SERVER: &str = "cloudflare-dns.com";
const UDP_HEADER_SIZE: usize = 8;
/// src/rust/net_tcp.rs's events (src/browser/fake_network.js TCP_EVENT_*)
const TCP_EVENT_FRAME: i32 = 0;
const TCP_EVENT_NEW: i32 = 1;
const TCP_EVENT_DATA: i32 = 4;
const TCP_EVENT_SHUTDOWN: i32 = 5;
const TCP_EVENT_CLOSE: i32 = 6;
const TCP_EVENT_RELEASE: i32 = 7;
const ETH_HEADER_SIZE: usize = 14;

/// The card the network's frames go to: the NE2000, or virtio-net (the core's index of its transport)
#[derive(Clone, Copy, Default)]
pub(crate) enum Card {
    #[default]
    Ne2k,
    Virtio(i32),
}

#[derive(Default)]
pub(crate) struct Network {
    pub present: bool,
    card: Card,
    /// every frame to the page (a relay outside), none to the services
    relay: bool,
    /// DNS over HTTPS: the server's URL for questions
    doh_url: String,
    /// frames for the guest, delivered after the slice; frames from the guest for the page
    pub to_guest: Vec<Vec<u8>>,
    pub to_page: Vec<Vec<u8>>,
    /// the guest's HTTP connections to port 80, by the core's handle (src/browser/fetch_network.js)
    http: HashMap<i32, Http>,
    /// all of the guest's TCP connections as streams of a wisp server (src/frontend/src/wisp.rs)
    wisp: Option<super::wisp::SharedWisp>,
}

/// An HTTP request on its way in: the bytes so far; once the head is read, the request waiting for the rest of its body
#[derive(Default)]
struct Http {
    buffer: Vec<u8>,
    request: Option<Request>,
}

struct Request {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    content_length: usize,
}

/// What a connection's reply needs of the core, outside the slice (the core's exports and memory)
#[derive(Clone)]
struct Wire {
    exports: Object,
    memory: WebAssembly::Memory,
    id: i32,
    card: Card,
}

impl Wire {
    fn write(&self, data: &[u8]) {
        let at = call(&self.exports, "net_input", &[num(data.len() as f64)]).as_f64().unwrap_or(0.0) as u32;
        Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), at, data.len() as u32).copy_from(data);
        call(&self.exports, "net_tcp_write", &[num(self.id as f64), num(data.len() as f64), JsValue::from_bool(true)]);
    }

    fn close(&self) { call(&self.exports, "net_tcp_close", &[num(self.id as f64)]); }

    fn respond_text_and_close(&self, status: u16, status_text: &str, body: &str) {
        let head = format!("HTTP/1.1 {} {}\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            status, status_text, body.len());
        self.write(&[head.as_bytes(), body.as_bytes()].concat());
        self.close();
    }
}

/// src/browser/fetch_network.js parse_http_header
fn parse_header(line: &str) -> Option<(String, String)> {
    let (key, value) = line.split_once(':')?;
    let value = value.trim();
    let key_ok = !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    let value_ok = !value.is_empty() && value.bytes().all(|b| (0x20..=0x7E).contains(&b));
    (key_ok && value_ok).then(|| (key.to_string(), value.to_string()))
}

/// The page's origin is https: (a request to http: would be mixed content)
fn page_is_https() -> bool {
    let location = get(&js_sys::global(), "location");
    !location.is_undefined() && get(&location, "protocol").as_string().as_deref() == Some("https:")
}

impl Network {
    /// Whether the machine has an NE2000 card
    pub(crate) fn has_ne2k(&self) -> bool { self.present && matches!(self.card, Card::Ne2k) }

    /// After a restore: the connections and frames of before are gone
    pub(crate) fn reset(&mut self) {
        self.to_guest.clear();
        self.to_page.clear();
        self.http.clear();
    }
}

impl Http {
    /// More of the request; Err: the request is not valid (the 400 reply's text)
    fn take(&mut self, data: &[u8]) -> Result<Option<Request>, String> {
        self.buffer.extend_from_slice(data);
        if self.request.is_none() {
            let sep = match self.buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                Some(sep) => sep,
                None => return Ok(None),
            };
            let head = String::from_utf8_lossy(&self.buffer[..sep]).into_owned();
            self.buffer.drain(..sep + 4);
            let mut lines = head.split("\r\n");
            let first: Vec<&str> = lines.next().unwrap_or("").split(' ').collect();
            let (method, target) = (first[0].to_string(), first.get(1).copied().unwrap_or("/"));
            let (mut scheme, mut host, mut path) = match target.split_once("://") {
                Some((scheme, rest)) if scheme == "http" || scheme == "https" => {
                    let (host, path) = rest.find('/').map_or((rest, "/"), |i| (&rest[..i], &rest[i..]));
                    (scheme.to_string(), host.to_string(), path.to_string())
                },
                _ => ("http".to_string(), "host".to_string(), target.to_string()),
            };
            let mut headers = vec![];
            for line in lines {
                match parse_header(line) {
                    Some((key, value)) if key.eq_ignore_ascii_case("host") => host = value,
                    Some(header) => headers.push(header),
                    None => return Err(format!("Invalid header in request: {}", line)),
                }
            }
            if scheme == "http" && page_is_https() {
                scheme = "https".to_string();
            }
            // N.external: the page's own host's port N
            if let Some(port) = host.strip_suffix(".external") {
                match port.parse::<u16>() {
                    Ok(port) if port > 0 => {
                        scheme = "http".to_string();
                        host = format!("localhost:{}", port);
                    },
                    _ => return Err(format!("Unknown port for localhost: {}://{}{}", scheme, host, path)),
                }
            }
            if path.is_empty() {
                path = "/".to_string();
            }
            let has_body = method.eq_ignore_ascii_case("put") || method.eq_ignore_ascii_case("post");
            let content_length = if has_body {
                headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-length")).and_then(|(_, v)| v.parse().ok()).unwrap_or(0)
            }
            else {
                0
            };
            self.request = Some(Request { method, url: format!("{}://{}{}", scheme, host, path), headers, content_length });
        }
        let want = self.request.as_ref().unwrap().content_length;
        if self.buffer.len() < want {
            return Ok(None);
        }
        Ok(self.request.take())
    }
}

/// The request through the page's fetch, its response to the guest (src/browser/fetch_network.js dispatch_fetch)
async fn dispatch_fetch(wire: Wire, request: Request, body: Vec<u8>) {
    let result: Result<(), JsValue> = async {
        let init = Object::new();
        Reflect::set(&init, &"method".into(), &request.method.as_str().into())?;
        let headers: Array = request.headers.iter()
            .filter(|(k, _)| !["connection", "keep-alive"].contains(&k.to_ascii_lowercase().as_str()))
            .map(|(k, v)| Array::of2(&k.into(), &v.into())).collect();
        Reflect::set(&init, &"headers".into(), &headers)?;
        if request.content_length > 0 || !body.is_empty() && request.method.eq_ignore_ascii_case("post") {
            Reflect::set(&init, &"body".into(), &Uint8Array::from(&body[..]))?;
        }
        let fetch: Function = get(&js_sys::global(), "fetch").dyn_into()?;
        let response = JsFuture::from(fetch.call2(&JsValue::NULL, &request.url.as_str().into(), &init)?.dyn_into::<Promise>()?).await?;
        let mut head = format!("HTTP/1.1 {} {}", get(&response, "status").as_f64().unwrap_or(0.0),
            get(&response, "statusText").as_string().unwrap_or_default());
        if let Some(entries) = js_sys::try_iter(&get(&response, "headers"))? {
            for entry in entries {
                let entry: Array = entry?.dyn_into()?;
                let key = entry.get(0).as_string().unwrap_or_default();
                if !["content-encoding", "keep-alive", "content-length", "transfer-encoding", "connection"].contains(&key.as_str()) {
                    head += &format!("\r\n{}: {}", key, entry.get(1).as_string().unwrap_or_default());
                }
            }
        }
        head += &format!("\r\nx-was-fetch-redirected: {}\r\nx-fetch-resp-url: {}\r\nconnection: close\r\n\r\n",
            super::truthy(&get(&response, "redirected")), get(&response, "url").as_string().unwrap_or_default());
        let array_buffer: Function = get(&response, "arrayBuffer").dyn_into()?;
        let data = JsFuture::from(array_buffer.call0(&response)?.dyn_into::<Promise>()?).await?;
        wire.write(head.as_bytes());
        wire.write(&Uint8Array::new(&data).to_vec());
        wire.close();
        Ok(())
    }.await;
    if let Err(e) = result {
        let message = Reflect::get(&e, &"message".into()).ok().and_then(|m| m.as_string()).unwrap_or_else(|| format!("{:?}", e));
        web_log(&format!("Fetch Failed: {}\n{}", request.url, message));
        wire.respond_text_and_close(502, "Fetch Error", &format!("Fetch {} failed:\n\n{}", request.url, message));
    }
}

/// The question to the DoH server, its answer to the guest from the router's port 53 (src/browser/fake_network.js
/// handle_fake_dns_doh); no answer when the server does not
async fn dns_over_https(wire: Wire, url: String, frame: Vec<u8>, question: Vec<u8>) {
    let result: Result<(), JsValue> = async {
        let init = Object::new();
        Reflect::set(&init, &"method".into(), &"POST".into())?;
        Reflect::set(&init, &"headers".into(), &Array::of1(&Array::of2(&"content-type".into(), &"application/dns-message".into())))?;
        Reflect::set(&init, &"body".into(), &Uint8Array::from(&question[..]))?;
        let fetch: Function = get(&js_sys::global(), "fetch").dyn_into()?;
        let response = JsFuture::from(fetch.call2(&JsValue::NULL, &url.as_str().into(), &init)?.dyn_into::<Promise>()?).await?;
        let array_buffer: Function = get(&response, "arrayBuffer").dyn_into()?;
        let answer = Uint8Array::new(&JsFuture::from(array_buffer.call0(&response)?.dyn_into::<Promise>()?).await?).to_vec();
        let input = [&frame[..], &answer[..]].concat();
        let at = call(&wire.exports, "net_input", &[num(input.len() as f64)]).as_f64().unwrap_or(0.0) as u32;
        Uint8Array::new_with_byte_offset_and_length(&wire.memory.buffer(), at, input.len() as u32).copy_from(&input);
        let length = call(&wire.exports, "net_udp_reply", &[num(0.0), num(frame.len() as f64), num(53.0)]).as_f64().unwrap_or(0.0) as u32;
        if length > 0 {
            let out = call(&wire.exports, "net_output", &[]).as_f64().unwrap_or(0.0) as u32;
            let reply = Uint8Array::new_with_byte_offset_and_length(&wire.memory.buffer(), out, length).to_vec();
            deliver(&wire.exports, &wire.memory, wire.card, &reply);
        }
        Ok(())
    }.await;
    if let Err(e) = result {
        web_log(&format!("DNS over HTTPS failed: {}\n{:?}", url, e));
    }
}

/// A frame onto the wire to the card (src/ne2k.js receive: its filter, ring and interrupt are the core's; or
/// src/virtio_net.js's: to the receive queue, dropped when the driver has no buffer)
fn deliver(exports: &Object, memory: &WebAssembly::Memory, card: Card, frame: &[u8]) {
    if let Card::Virtio(d) = card {
        let at = call(exports, "virtio_scratch", &[num(frame.len() as f64)]).as_f64().unwrap_or(0.0) as u32;
        Uint8Array::new_with_byte_offset_and_length(&memory.buffer(), at, frame.len() as u32).copy_from(frame);
        call(exports, "virtio_net_receive", &[num(d as f64), num(frame.len() as f64)]);
        return;
    }
    let at = call(exports, "ne2k_scratch", &[num(frame.len() as f64)]).as_f64().unwrap_or(0.0) as u32;
    Uint8Array::new_with_byte_offset_and_length(&memory.buffer(), at, frame.len() as u32).copy_from(frame);
    if super::truthy(&call(exports, "ne2k_filter", &[num(frame.len() as f64)])) {
        call(exports, "ne2k_store", &[num(frame.len() as f64)]);
    }
}

pub(crate) fn web_log(text: &str) {
    let console = get(&js_sys::global(), "console");
    if let Ok(warn) = get(&console, "warn").dyn_into::<Function>() {
        let _ = warn.call1(&console, &text.into());
    }
}

impl Core {
    fn int(&self, name: &str, args: &[JsValue]) -> u32 { self.call(name, args).as_f64().unwrap_or(0.0) as u32 }

    /// The card (src/ne2k.js: port 0x300, PCI 00:05.0, a MAC address 00:22:15:xx:xx:xx; or virtio-net) and the
    /// services' settings
    pub(crate) fn net_setup(&self, relay: bool, doh_server: Option<String>, virtio: bool, wisp_url: Option<String>) -> Result<(), String> {
        let card = if virtio {
            Card::Virtio(self.virtio_net_setup()?)
        }
        else {
            let random = || (js_sys::Math::random() * 255.0) as u32;
            let mac_low = 0x15u32 << 24 | random() << 16 | random() << 8 | random();
            self.call("ne2k_add", &[num(0x300 as f64), num((0x05 << 3) as f64), num(0x0022 as f64), num(mac_low as f64)]);
            Card::Ne2k
        };
        let be = |b: &[u8]| b.iter().fold(0u32, |a, &x| a << 8 | x as u32) as f64;
        self.call("net_configure", &[num(0.0), num(be(&ROUTER_MAC[..4])), num(be(&ROUTER_MAC[4..])), num(be(&ROUTER_IP)),
            num(be(&VM_IP)), JsValue::from_bool(true), JsValue::from_bool(doh_server.is_none()), num(0.0)]);
        let mut network = self.network.borrow_mut();
        network.present = true;
        network.card = card;
        network.relay = relay;
        // (a host as src/browser/fake_network.js takes it; or the URL itself)
        let server = doh_server.filter(|s| !s.is_empty()).unwrap_or_else(|| DEFAULT_DOH_SERVER.to_string());
        network.doh_url = if server.contains("://") { server } else { format!("https://{}/dns-query", server) };
        network.wisp = wisp_url.map(|url| super::wisp::create(url, self.exports.clone(), self.memory.clone()));
        Ok(())
    }

    /// A frame the card sent (the ne2k_send import; virtio-net's model event)
    pub(crate) fn net_send(&self, data: u32, length: i32) {
        let frame = Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), data, length.max(0) as u32).to_vec();
        if self.network.borrow().relay {
            self.network.borrow_mut().to_page.push(frame);
            return;
        }
        let at = self.int("net_input", &[num(frame.len() as f64)]);
        Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), at, frame.len() as u32).copy_from(&frame);
        let result = self.call("net_handle", &[num(0.0), num(js_sys::Date::now())]).as_f64().unwrap_or(0.0) as i32;
        if result > 0 {
            let at = self.int("net_output", &[]);
            let reply = Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), at, result as u32).to_vec();
            self.network.borrow_mut().to_guest.push(reply);
        }
        else if result == NET_NONE {
            self.network.borrow_mut().to_page.push(frame);
        }
        else if result == NET_DOH {
            // (the UDP payload: after the IPv4 header and the UDP header, as far as the IPv4 length goes)
            let ihl = (frame[ETH_HEADER_SIZE] & 0x0F) as usize * 4;
            let ip_length = u16::from_be_bytes([frame[ETH_HEADER_SIZE + 2], frame[ETH_HEADER_SIZE + 3]]) as usize;
            let ip_end = ETH_HEADER_SIZE + ip_length.min(frame.len() - ETH_HEADER_SIZE);
            let question = frame[(ETH_HEADER_SIZE + ihl + UDP_HEADER_SIZE).min(ip_end)..ip_end].to_vec();
            let wire = Wire { exports: self.exports.clone(), memory: self.memory.clone(), id: 0, card: self.network.borrow().card };
            wasm_bindgen_futures::spawn_local(dns_over_https(wire, self.network.borrow().doh_url.clone(), frame, question));
        }
    }

    /// The core's TCP (src/rust/net_tcp.rs) has something for a connection: its frames go to the guest; a
    /// connection to port 80 is HTTP, relayed through the page's fetch (src/browser/fetch_network.js), others are
    /// refused (no handler: the core resets them)
    pub(crate) fn net_tcp_event(&self, id: i32, kind: i32, data: u32, length: i32) {
        let bytes = || Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), data, length.max(0) as u32).to_vec();
        match kind {
            TCP_EVENT_FRAME => self.network.borrow_mut().to_guest.push(bytes()),
            TCP_EVENT_NEW => {
                let syn = bytes();
                let tcp = ETH_HEADER_SIZE + (syn.get(ETH_HEADER_SIZE).copied().unwrap_or(0) & 0x0F) as usize * 4;
                let dport = syn.get(tcp + 2..tcp + 4).map_or(0, |p| u16::from_be_bytes([p[0], p[1]]));
                let wisp = self.network.borrow().wisp.clone();
                if let Some(wisp) = wisp {
                    // every connection a stream (src/browser/wisp_network.js on_tcp_connection)
                    let ip = ETH_HEADER_SIZE + 16;
                    let host = syn.get(ip..ip + 4).map_or([0; 4], |h| [h[0], h[1], h[2], h[3]]);
                    super::wisp::tcp_new(&wisp, id, host, dport);
                    self.call("net_tcp_accept", &[num(id as f64), JsValue::from_bool(false), num(0.0), num(0.0)]);
                }
                else if dport == 80 {
                    self.network.borrow_mut().http.insert(id, Http::default());
                    self.call("net_tcp_accept", &[num(id as f64), JsValue::from_bool(false), num(0.0), num(0.0)]);
                }
            },
            TCP_EVENT_DATA | TCP_EVENT_SHUTDOWN | TCP_EVENT_CLOSE | TCP_EVENT_RELEASE
                if self.network.borrow().wisp.as_ref().is_some_and(|w| super::wisp::tcp_handles(w, id)) =>
            {
                let wisp = self.network.borrow().wisp.clone().unwrap();
                if kind == TCP_EVENT_DATA {
                    super::wisp::tcp_data(&wisp, id, bytes());
                }
                else {
                    // (wisp has no half-close: a shutdown closes the stream, as src/browser/wisp_network.js)
                    super::wisp::tcp_closed(&wisp, id);
                }
            },
            TCP_EVENT_DATA => {
                let result = match self.network.borrow_mut().http.get_mut(&id) {
                    Some(http) => http.take(&bytes()).map(|r| r.map(|r| (r, std::mem::take(&mut http.buffer)))),
                    None => return,
                };
                let wire = Wire { exports: self.exports.clone(), memory: self.memory.clone(), id, card: self.network.borrow().card };
                match result {
                    Ok(Some((request, body))) => wasm_bindgen_futures::spawn_local(dispatch_fetch(wire, request, body)),
                    Ok(None) => {},
                    Err(text) => wire.respond_text_and_close(400, "Bad Request", &text),
                }
            },
            TCP_EVENT_RELEASE => {
                self.network.borrow_mut().http.remove(&id);
            },
            _ => {},
        }
    }

    /// A frame onto the wire to the card
    pub(crate) fn net_deliver(&self, frame: &[u8]) { deliver(&self.exports, &self.memory, self.network.borrow().card, frame); }
}

#[wasm_bindgen]
impl Machine {
    /// The frames the guest sent that the front end's services did not answer, since the last call, for the page to
    /// relay (each an Ethernet frame)
    pub fn take_net_frames(&self) -> Vec<Uint8Array> {
        let core = self.core.borrow();
        let frames = std::mem::take(&mut core.as_ref().unwrap().network.borrow_mut().to_page);
        frames.iter().map(|f| Uint8Array::from(&f[..])).collect()
    }

    /// An Ethernet frame from outside for the guest
    pub fn net_receive(&self, frame: &[u8]) {
        self.core.borrow().as_ref().unwrap().net_deliver(frame);
    }
}

impl Machine {
    /// The services' replies, to the card after the slice
    pub(crate) fn deliver_net(&self) {
        let core = self.core.borrow();
        let core = core.as_ref().unwrap();
        let frames = std::mem::take(&mut core.network.borrow_mut().to_guest);
        for frame in frames {
            core.net_deliver(&frame);
        }
    }
}
