// The emulated network's TCP (the host side of the fetch and wisp adapters' connections, src/browser/fake_network.js):
// the connection table, the state machine, the send buffer and the frames to the guest. A connection's events (a new
// connection from the guest, connected, a probe's answer, data, the guest's FIN or RST) and the frames for the guest go
// to JavaScript through js::net_tcp_event, where a TCPConnection is this connection's handle. Frames are as
// fake_network.js built them, byte for byte; sequence numbers are kept as it kept them (unwrapped, written modulo 2**32).

use crate::cpu::cpu::js;
use crate::net;
use std::collections::VecDeque;

pub const STATE_CLOSED: u8 = 0;
pub const STATE_SYN_RECEIVED: u8 = 1;
pub const STATE_SYN_SENT: u8 = 2;
pub const STATE_SYN_PROBE: u8 = 3;
pub const STATE_ESTABLISHED: u8 = 4;
pub const STATE_FIN_WAIT_1: u8 = 5;
pub const STATE_CLOSE_WAIT: u8 = 6;
pub const STATE_FIN_WAIT_2: u8 = 7;
pub const STATE_LAST_ACK: u8 = 8;
pub const STATE_CLOSING: u8 = 9;

/// js::net_tcp_event's kinds
const EVENT_FRAME: i32 = 0;
const EVENT_NEW: i32 = 1;
const EVENT_CONNECT: i32 = 2;
const EVENT_PROBE: i32 = 3;
const EVENT_DATA: i32 = 4;
const EVENT_SHUTDOWN: i32 = 5;
const EVENT_CLOSE: i32 = 6;
const EVENT_RELEASE: i32 = 7;

const FIN: u8 = 0x01;
const SYN: u8 = 0x02;
const RST: u8 = 0x04;
const PSH: u8 = 0x08;
const ACK: u8 = 0x10;

const ETH_HEADER_SIZE: usize = 14;
const IPV4_HEADER_SIZE: usize = 20;
const TCP_HEADER_SIZE: usize = 20;
const IPV4_PROTO_TCP: u8 = 6;

struct Conn {
    generation: u32,
    adapter: i32,
    /// in the adapter's table (accepted or connecting): the guest's segments reach it
    listed: bool,
    /// out of the table for good: its slot is freed once no call into here is running
    released: bool,
    state: u8,
    // the router's side (src) and the guest's (dest)
    hsrc: [u8; 6],
    psrc: [u8; 4],
    sport: u16,
    hdest: [u8; 6],
    pdest: [u8; 4],
    dport: u16,
    mtu: usize,
    seq: i64,
    ack: i64,
    start_seq: i64,
    winsize: u16,
    last_received_ackn: Option<i64>,
    // the last segment's (accept's default)
    last_seq: i64,
    last_winsize: u16,
    send_buffer: VecDeque<u8>,
    pending: bool,
    in_active_close: bool,
    delayed_send_fin: bool,
    delayed_state: u8,
}

/// A segment from the guest
struct Segment<'a> {
    eth_src: [u8; 6],
    eth_dest: [u8; 6],
    ip_src: [u8; 4],
    ip_dest: [u8; 4],
    sport: u16,
    dport: u16,
    seq: i64,
    ackn: i64,
    winsize: u16,
    flags: u8,
    data: &'a [u8],
}

impl Segment<'_> {
    fn has(&self, flag: u8) -> bool { self.flags & flag != 0 }
}

static mut CONNS: Vec<Option<Conn>> = Vec::new();
static mut GENERATION: u32 = 0;
static mut DEPTH: u32 = 0;

/// A connection's handle: its slot and its generation (a stale handle finds nothing)
fn handle(slot: usize, generation: u32) -> i32 { (generation << 12 | slot as u32) as i32 & 0x7FFF_FFFF }

#[allow(static_mut_refs)]
unsafe fn slot_of(id: i32) -> Option<usize> {
    if id < 0 {
        return None;
    }
    let slot = (id & 0xFFF) as usize;
    match CONNS.get(slot) {
        Some(Some(c)) if handle(slot, c.generation) == id => Some(slot),
        _ => None,
    }
}

#[allow(static_mut_refs)]
unsafe fn conn(slot: usize) -> &'static mut Conn { CONNS[slot].as_mut().unwrap() }

#[allow(static_mut_refs)]
unsafe fn allocate(c: Conn) -> Option<usize> {
    let slot = match CONNS.iter().position(|c| c.is_none()) {
        Some(slot) => slot,
        None if CONNS.len() < 0x1000 => {
            CONNS.push(None);
            CONNS.len() - 1
        },
        None => return None,
    };
    CONNS[slot] = Some(c);
    Some(slot)
}

/// The listed connection of the guest's segment (its addresses and ports)
#[allow(static_mut_refs)]
unsafe fn find(adapter: i32, guest_ip: [u8; 4], guest_port: u16, router_ip: [u8; 4], router_port: u16) -> Option<usize> {
    CONNS.iter().position(|c| match c {
        Some(c) => {
            c.listed
                && c.adapter == adapter
                && c.pdest == guest_ip
                && c.dport == guest_port
                && c.psrc == router_ip
                && c.sport == router_port
        },
        None => false,
    })
}

/// Entering and leaving a call from JavaScript (they nest: an event's handler calls in again): released connections
/// are freed when the outermost one returns
unsafe fn enter() { DEPTH += 1; }

#[allow(static_mut_refs)]
unsafe fn leave() {
    if DEPTH == 1 {
        // (JavaScript forgets their handles: the release event's handler doesn't call in)
        let released: Vec<usize> =
            (0..CONNS.len()).filter(|&slot| CONNS[slot].as_ref().map_or(false, |c| c.released)).collect();
        for slot in released {
            event(slot, EVENT_RELEASE, &[]);
            CONNS[slot] = None;
        }
    }
    DEPTH -= 1;
}

unsafe fn event(slot: usize, kind: i32, data: &[u8]) {
    let c = conn(slot);
    let (adapter, id) = (c.adapter, handle(slot, c.generation));
    js::net_tcp_event(adapter, id, kind, data.as_ptr() as u32, data.len() as i32);
}

/// A TCP segment in an IPv4 packet in an Ethernet frame
fn frame(
    hsrc: [u8; 6],
    hdest: [u8; 6],
    psrc: [u8; 4],
    pdest: [u8; 4],
    ip_id: u16,
    sport: u16,
    dport: u16,
    seq: i64,
    ackn: i64,
    winsize: u16,
    flags: u8,
    mss: Option<u16>,
    data: &[u8],
) -> Vec<u8> {
    let header = if mss.is_some() { TCP_HEADER_SIZE + 4 } else { TCP_HEADER_SIZE };
    let tcp_length = header + data.len();
    let ip_length = IPV4_HEADER_SIZE + tcp_length;
    let mut f = vec![0u8; ETH_HEADER_SIZE + ip_length];
    f[0..6].copy_from_slice(&hdest);
    f[6..12].copy_from_slice(&hsrc);
    f[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
    let ip = &mut f[ETH_HEADER_SIZE..];
    ip[0] = 4 << 4 | 5;
    ip[2..4].copy_from_slice(&(ip_length as u16).to_be_bytes());
    ip[4..6].copy_from_slice(&ip_id.to_be_bytes());
    // (DF)
    ip[6] = 2 << 5;
    ip[8] = 32;
    ip[9] = IPV4_PROTO_TCP;
    ip[12..16].copy_from_slice(&psrc);
    ip[16..20].copy_from_slice(&pdest);
    let sum = net::checksum(&ip[..IPV4_HEADER_SIZE], 0);
    ip[10..12].copy_from_slice(&sum.to_be_bytes());
    let tcp = &mut ip[IPV4_HEADER_SIZE..];
    tcp[0..2].copy_from_slice(&sport.to_be_bytes());
    tcp[2..4].copy_from_slice(&dport.to_be_bytes());
    tcp[4..8].copy_from_slice(&(seq as u32).to_be_bytes());
    tcp[8..12].copy_from_slice(&(ackn as u32).to_be_bytes());
    tcp[12] = ((header >> 2) << 4) as u8;
    tcp[13] = flags;
    tcp[14..16].copy_from_slice(&winsize.to_be_bytes());
    if let Some(mss) = mss {
        tcp[20] = 2;
        tcp[21] = 4;
        tcp[22..24].copy_from_slice(&mss.to_be_bytes());
    }
    tcp[header..].copy_from_slice(data);
    let pseudo = (psrc[0] as u32) << 8 | psrc[1] as u32;
    let pseudo = pseudo + ((psrc[2] as u32) << 8 | psrc[3] as u32);
    let pseudo = pseudo + ((pdest[0] as u32) << 8 | pdest[1] as u32);
    let pseudo = pseudo + ((pdest[2] as u32) << 8 | pdest[3] as u32);
    let pseudo = pseudo + IPV4_PROTO_TCP as u32 + tcp_length as u32;
    let sum = net::checksum(tcp, pseudo);
    tcp[16..18].copy_from_slice(&sum.to_be_bytes());
    f
}

/// fake_network.js's ipv4_reply: from the connection's ports, its window, ACK
unsafe fn ipv4_reply(slot: usize, flags: u8, data: &[u8]) -> Vec<u8> {
    let c = conn(slot);
    frame(c.hsrc, c.hdest, c.psrc, c.pdest, 0, c.sport, c.dport, c.seq, c.ack, c.winsize, ACK | flags, None, data)
}

/// fake_network.js's packet_reply: to the segment's ports, with its window, only the given flags
unsafe fn packet_reply(slot: usize, s: &Segment, flags: u8) -> Vec<u8> {
    let c = conn(slot);
    frame(c.hsrc, c.hdest, c.psrc, c.pdest, 0, s.dport, s.sport, c.seq, c.ack, s.winsize, flags, None, &[])
}

unsafe fn send(slot: usize, f: &[u8]) { event(slot, EVENT_FRAME, f); }

unsafe fn release(slot: usize) {
    let c = conn(slot);
    if c.listed {
        c.listed = false;
        c.released = true;
        c.state = STATE_CLOSED;
    }
}

unsafe fn pump(slot: usize) {
    let c = conn(slot);
    if !c.send_buffer.is_empty() && !c.pending {
        let n = c.send_buffer.len().min(c.mtu - IPV4_HEADER_SIZE - TCP_HEADER_SIZE);
        let data: Vec<u8> = c.send_buffer.iter().take(n).copied().collect();
        let f = ipv4_reply(slot, PSH, &data);
        conn(slot).pending = true;
        send(slot, &f);
    }
}

unsafe fn connect(slot: usize) {
    let c = conn(slot);
    c.seq = 1338;
    c.ack = 1;
    c.start_seq = 0;
    c.winsize = 64240;
    if c.state != STATE_SYN_PROBE {
        c.state = STATE_SYN_SENT;
    }
    let f = frame(c.hsrc, c.hdest, c.psrc, c.pdest, 2345, c.sport, c.dport, 1337, 0, 0, SYN, None, &[]);
    send(slot, &f);
}

unsafe fn accept(slot: usize, seq: i64, winsize: u16) {
    let c = conn(slot);
    c.listed = true;
    c.released = false;
    c.seq = 1338;
    c.ack = seq + 1;
    c.start_seq = seq;
    c.winsize = winsize;
    let mss = (c.mtu - TCP_HEADER_SIZE - IPV4_HEADER_SIZE) as u16;
    let f = frame(c.hsrc, c.hdest, c.psrc, c.pdest, 0, c.sport, c.dport, 1337, c.ack, winsize, SYN | ACK, Some(mss), &[]);
    c.state = STATE_ESTABLISHED;
    send(slot, &f);
}

unsafe fn process(slot: usize, s: &Segment) {
    {
        let c = conn(slot);
        c.last_seq = s.seq;
        c.last_winsize = s.winsize;
    }
    let state = conn(slot).state;
    if state == STATE_CLOSED {
        let f = packet_reply(slot, s, RST);
        send(slot, &f);
        return;
    }
    else if s.has(RST) {
        if state == STATE_SYN_PROBE {
            event(slot, EVENT_PROBE, &[0]);
            release(slot);
            return;
        }
        event(slot, EVENT_CLOSE, &[]);
        release(slot);
        return;
    }
    else if s.has(SYN) {
        if state == STATE_SYN_SENT && s.has(ACK) {
            let c = conn(slot);
            c.ack = s.seq + 1;
            c.start_seq = s.seq;
            c.last_received_ackn = Some(s.ackn);
            let f = ipv4_reply(slot, 0, &[]);
            send(slot, &f);
            conn(slot).state = STATE_ESTABLISHED;
            event(slot, EVENT_CONNECT, &[]);
        }
        else if state == STATE_SYN_PROBE && s.has(ACK) {
            event(slot, EVENT_PROBE, &[1]);
            let f = packet_reply(slot, s, RST);
            send(slot, &f);
            release(slot);
        }
        return;
    }

    if s.has(ACK) {
        let state = conn(slot).state;
        if state == STATE_SYN_RECEIVED {
            conn(slot).state = STATE_ESTABLISHED;
        }
        else if state == STATE_FIN_WAIT_1 {
            if !s.has(FIN) {
                conn(slot).state = STATE_FIN_WAIT_2;
            }
        }
        else if state == STATE_CLOSING || state == STATE_LAST_ACK {
            release(slot);
            return;
        }
    }

    match conn(slot).last_received_ackn {
        None => conn(slot).last_received_ackn = Some(s.ackn),
        Some(last) => {
            let n_ack = s.ackn - last;
            if n_ack > 0 {
                let c = conn(slot);
                c.last_received_ackn = Some(s.ackn);
                let n = (n_ack as usize).min(c.send_buffer.len());
                c.send_buffer.drain(..n);
                c.seq += n_ack;
                c.pending = false;
                if c.delayed_send_fin && c.send_buffer.is_empty() {
                    c.delayed_send_fin = false;
                    c.state = c.delayed_state;
                    let f = ipv4_reply(slot, FIN, &[]);
                    send(slot, &f);
                    return;
                }
            }
            else if n_ack < 0 {
                let f = packet_reply(slot, s, RST);
                send(slot, &f);
                event(slot, EVENT_CLOSE, &[]);
                release(slot);
                return;
            }
        },
    }

    if s.has(FIN) {
        conn(slot).ack += 1;
        let state = conn(slot).state;
        // (the reply's numbers: before the handlers run)
        if state == STATE_ESTABLISHED {
            let f = packet_reply(slot, s, ACK);
            conn(slot).state = STATE_CLOSE_WAIT;
            event(slot, EVENT_SHUTDOWN, &[]);
            send(slot, &f);
        }
        else if state == STATE_FIN_WAIT_1 {
            let f = packet_reply(slot, s, ACK);
            if s.has(ACK) {
                release(slot);
            }
            else {
                conn(slot).state = STATE_CLOSING;
            }
            send(slot, &f);
        }
        else if state == STATE_FIN_WAIT_2 {
            let f = packet_reply(slot, s, ACK);
            release(slot);
            send(slot, &f);
        }
        else {
            let f = packet_reply(slot, s, RST);
            release(slot);
            event(slot, EVENT_CLOSE, &[]);
            send(slot, &f);
        }
    }
    else if conn(slot).ack != s.seq {
        // a keep-alive (RFC 9293, 3.8.4: SEG.SEQ = SND.NXT-1, maybe with one octet) or out of order: acknowledged
        let f = packet_reply(slot, s, ACK);
        send(slot, &f);
    }
    else if s.has(ACK) && !s.data.is_empty() {
        conn(slot).ack += s.data.len() as i64;
        let f = ipv4_reply(slot, 0, &[]);
        send(slot, &f);
        event(slot, EVENT_DATA, s.data);
    }

    pump(slot);
}

/// A TCP segment from the guest (the frame `data`, of adapter `adapter`)
pub unsafe fn input(adapter: i32, router_mac: [u8; 6], data: &[u8]) {
    let ip = &data[ETH_HEADER_SIZE..];
    let ihl = (ip[0] & 0x0F) as usize * 4;
    let end = (u16::from_be_bytes([ip[2], ip[3]]) as usize).min(ip.len());
    let tcp = &ip[ihl.min(end)..end];
    if tcp.len() < TCP_HEADER_SIZE {
        return;
    }
    let doff = (tcp[12] >> 4) as usize * 4;
    let s = Segment {
        eth_dest: data[0..6].try_into().unwrap(),
        eth_src: data[6..12].try_into().unwrap(),
        ip_src: ip[12..16].try_into().unwrap(),
        ip_dest: ip[16..20].try_into().unwrap(),
        sport: u16::from_be_bytes([tcp[0], tcp[1]]),
        dport: u16::from_be_bytes([tcp[2], tcp[3]]),
        seq: u32::from_be_bytes([tcp[4], tcp[5], tcp[6], tcp[7]]) as i64,
        ackn: u32::from_be_bytes([tcp[8], tcp[9], tcp[10], tcp[11]]) as i64,
        winsize: u16::from_be_bytes([tcp[14], tcp[15]]),
        flags: tcp[13],
        data: &tcp[doff.min(tcp.len())..],
    };
    enter();
    let mut found = find(adapter, s.ip_src, s.sport, s.ip_dest, s.dport);

    if s.has(SYN) && !s.has(ACK) {
        if let Some(old) = found {
            // (the guest's port is open again: the old connection is forgotten)
            conn(old).listed = false;
            conn(old).released = true;
        }
        GENERATION = GENERATION.wrapping_add(1) & 0x7FFFF;
        let new = Conn {
            generation: GENERATION,
            adapter,
            listed: false,
            released: false,
            state: STATE_SYN_RECEIVED,
            hsrc: s.eth_dest,
            psrc: s.ip_dest,
            sport: s.dport,
            hdest: s.eth_src,
            pdest: s.ip_src,
            dport: s.sport,
            mtu: net::mtu(adapter),
            seq: 0,
            ack: 0,
            start_seq: 0,
            winsize: 0,
            last_received_ackn: None,
            last_seq: s.seq,
            last_winsize: s.winsize,
            send_buffer: VecDeque::new(),
            pending: false,
            in_active_close: false,
            delayed_send_fin: false,
            delayed_state: STATE_CLOSED,
        };
        if let Some(slot) = allocate(new) {
            // JavaScript's TCPConnection for it, the "tcp-connection" event, the adapter's on_tcp_connection: it is
            // accepted there (or later: an unaccepted connection is gone once this returns)
            event(slot, EVENT_NEW, data);
            if conn(slot).listed {
                leave();
                return;
            }
            conn(slot).released = true;
        }
        found = None;
    }

    match found {
        Some(slot) => process(slot, &s),
        None => {
            // nobody's: reset
            let mut bop = s.ackn;
            if s.has(FIN) || s.has(SYN) {
                bop += 1;
            }
            let f = frame(
                router_mac,
                s.eth_src,
                s.ip_dest,
                s.ip_src,
                0,
                s.dport,
                s.sport,
                bop,
                s.seq + if s.has(SYN) { 1 } else { 0 },
                s.winsize,
                RST | if s.has(SYN) { ACK } else { 0 },
                None,
                &[],
            );
            js::net_tcp_event(adapter, -1, EVENT_FRAME, f.as_ptr() as u32, f.len() as i32);
        },
    }
    leave();
}

/// A connection to the guest's port `dport` from the router (fake_tcp_connect): from a free port of the dynamic
/// range, the first from `sport_0`; the guest's MAC address in two words. Its handle, or -1 (no port free)
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn net_tcp_connect(adapter: i32, dport: i32, sport_0: i32, mac_high: u32, mac_low: u32) -> i32 {
    const START: i32 = 49152;
    const RANGE: i32 = 65535 - START;
    let (router_mac, router_ip, vm_ip) = net::addresses(adapter);
    let dport = dport as u16;
    let mut sport = 0;
    let mut i = 0;
    loop {
        let candidate = (START + (sport_0 + i) % RANGE) as u16;
        i += 1;
        if find(adapter, vm_ip, dport, router_ip, candidate).is_none() {
            sport = candidate;
            break;
        }
        if i >= RANGE {
            break;
        }
    }
    if sport == 0 {
        return -1;
    }
    let mac = (mac_high as u64) << 16 | (mac_low as u64 & 0xFFFF);
    GENERATION = GENERATION.wrapping_add(1) & 0x7FFFF;
    let c = Conn {
        generation: GENERATION,
        adapter,
        listed: true,
        released: false,
        state: STATE_CLOSED,
        hsrc: router_mac,
        psrc: router_ip,
        sport,
        hdest: mac.to_be_bytes()[2..].try_into().unwrap(),
        pdest: vm_ip,
        dport,
        mtu: net::mtu(adapter),
        seq: 0,
        ack: 0,
        start_seq: 0,
        winsize: 0,
        last_received_ackn: None,
        last_seq: 0,
        last_winsize: 0,
        send_buffer: VecDeque::new(),
        pending: false,
        in_active_close: false,
        delayed_send_fin: false,
        delayed_state: STATE_CLOSED,
    };
    let slot = match allocate(c) {
        Some(slot) => slot,
        None => return -1,
    };
    let id = handle(slot, GENERATION);
    enter();
    connect(slot);
    leave();
    id
}

/// A connection's router-side port (its handle from net_tcp_connect), or -1
#[no_mangle]
pub unsafe fn net_tcp_port(id: i32) -> i32 { slot_of(id).map_or(-1, |slot| conn(slot).sport as i32) }

/// A connection's state (STATE_*; a freed one: closed)
#[no_mangle]
pub unsafe fn net_tcp_state(id: i32) -> i32 { slot_of(id).map_or(STATE_CLOSED as i32, |slot| conn(slot).state as i32) }

#[no_mangle]
pub unsafe fn net_tcp_set_state(id: i32, state: i32) {
    if let Some(slot) = slot_of(id) {
        conn(slot).state = state as u8;
    }
}

/// Accept the guest's connection: with its SYN's sequence number and window (has_segment: these, else the last
/// segment's)
#[no_mangle]
pub unsafe fn net_tcp_accept(id: i32, has_segment: bool, seq: f64, winsize: i32) {
    if let Some(slot) = slot_of(id) {
        let c = conn(slot);
        let (seq, winsize) = if has_segment { (seq as i64, winsize as u16) } else { (c.last_seq, c.last_winsize) };
        enter();
        accept(slot, seq, winsize);
        leave();
    }
}

/// Bytes at net::input for the guest (then sent as far as the guest has acknowledged: pump)
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn net_tcp_write(id: i32, length: u32, pump_now: bool) {
    if let Some(slot) = slot_of(id) {
        enter();
        let c = conn(slot);
        if !c.in_active_close {
            c.send_buffer.extend(&net::input()[..length as usize]);
        }
        if pump_now {
            pump(slot);
        }
        leave();
    }
}

/// Close the connection (a FIN once the send buffer is sent)
#[no_mangle]
pub unsafe fn net_tcp_close(id: i32) {
    let slot = match slot_of(id) {
        Some(slot) => slot,
        None => return,
    };
    enter();
    let c = conn(slot);
    if !c.in_active_close {
        c.in_active_close = true;
        let next = match c.state {
            STATE_ESTABLISHED | STATE_SYN_RECEIVED => Some(STATE_FIN_WAIT_1),
            STATE_CLOSE_WAIT => Some(STATE_LAST_ACK),
            _ => None,
        };
        match next {
            None => {
                release(slot);
                leave();
                return;
            },
            Some(next) => {
                if !c.send_buffer.is_empty() || c.pending {
                    c.delayed_send_fin = true;
                    c.delayed_state = next;
                }
                else {
                    c.state = next;
                    let f = ipv4_reply(slot, FIN, &[]);
                    send(slot, &f);
                }
            },
        }
    }
    pump(slot);
    leave();
}

/// Out of the adapter's table, closed
#[no_mangle]
pub unsafe fn net_tcp_release(id: i32) {
    if let Some(slot) = slot_of(id) {
        enter();
        release(slot);
        leave();
    }
}

#[no_mangle]
pub unsafe fn net_tcp_pump(id: i32) {
    if let Some(slot) = slot_of(id) {
        enter();
        pump(slot);
        leave();
    }
}
