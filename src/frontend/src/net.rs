// The network of the Rust front end: the NE2000 card is the core's (src/rust/cpu/ne2k.rs); its frames go to the
// core's network services (src/rust/net.rs: ARP and ping of the router, DHCP, NTP, static DNS, the UDP echo
// port), as src/browser/fake_network.js passes them, and their replies back to the card. A frame the services do not
// answer (TCP, other hosts) is kept for the page (take_net_frames), which can relay it; net_receive puts a frame
// from outside on the wire.

use super::{num, Core, Machine};
use js_sys::Uint8Array;
use wasm_bindgen::prelude::*;

/// src/browser/fetch_network.js's defaults: the router's MAC and IPv4 address, the guest's
const ROUTER_MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x01, 0x02, 0x03];
const ROUTER_IP: [u8; 4] = [192, 168, 86, 1];
const VM_IP: [u8; 4] = [192, 168, 86, 100];
/// src/rust/net.rs net_handle: no reply (the frame is not the services')
const NET_NONE: i32 = 0;
/// src/rust/net_tcp.rs's events: a frame for the guest
const TCP_EVENT_FRAME: i32 = 0;

#[derive(Default)]
pub(crate) struct Network {
    pub present: bool,
    /// frames for the guest, delivered after the slice; frames from the guest for the page
    pub to_guest: Vec<Vec<u8>>,
    pub to_page: Vec<Vec<u8>>,
}

impl Core {
    fn int(&self, name: &str, args: &[JsValue]) -> u32 { self.call(name, args).as_f64().unwrap_or(0.0) as u32 }

    /// The card (src/ne2k.js: port 0x300, PCI 00:05.0, a MAC address 00:22:15:xx:xx:xx) and the services' settings
    pub(crate) fn net_setup(&self) {
        let random = || (js_sys::Math::random() * 255.0) as u32;
        let mac_low = 0x15u32 << 24 | random() << 16 | random() << 8 | random();
        self.call("ne2k_add", &[num(0x300 as f64), num((0x05 << 3) as f64), num(0x0022 as f64), num(mac_low as f64)]);
        let be = |b: &[u8]| b.iter().fold(0u32, |a, &x| a << 8 | x as u32) as f64;
        self.call("net_configure", &[num(0.0), num(be(&ROUTER_MAC[..4])), num(be(&ROUTER_MAC[4..])), num(be(&ROUTER_IP)),
            num(be(&VM_IP)), JsValue::from_bool(true), JsValue::from_bool(true), num(0.0)]);
        self.network.borrow_mut().present = true;
    }

    /// A frame the card sent (the ne2k_send import)
    pub(crate) fn net_send(&self, data: u32, length: i32) {
        let frame = Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), data, length.max(0) as u32).to_vec();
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
    }

    /// The core's TCP (src/rust/net_tcp.rs) has something for a connection: its frames go to the guest; the
    /// connections themselves are not served yet (as src/browser/fake_network.js without a handler)
    pub(crate) fn net_tcp_event(&self, kind: i32, data: u32, length: i32) {
        if kind == TCP_EVENT_FRAME {
            let frame = Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), data, length.max(0) as u32).to_vec();
            self.network.borrow_mut().to_guest.push(frame);
        }
    }

    /// A frame onto the wire to the card (src/ne2k.js receive: its filter, ring and interrupt are the core's)
    pub(crate) fn net_deliver(&self, frame: &[u8]) {
        let at = self.int("ne2k_scratch", &[num(frame.len() as f64)]);
        Uint8Array::new_with_byte_offset_and_length(&self.memory.buffer(), at, frame.len() as u32).copy_from(frame);
        if super::truthy(&self.call("ne2k_filter", &[num(frame.len() as f64)])) {
            self.call("ne2k_store", &[num(frame.len() as f64)]);
        }
    }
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
