// The emulated network's stateless services, for the host side's network adapters (src/browser/fake_network.js:
// the fetch and wisp adapters): a frame the guest sends is parsed here and answered here when it is ARP for the
// router's subnet, a ping, DHCP, NTP, DNS with static answers or the UDP echo port; TCP goes to src/rust/net_tcp.rs. DNS
// over HTTPS (which needs fetch) is left to JavaScript (net_handle's answer); net_udp_reply builds the frame of a DNS over HTTPS
// answer. Replies are as fake_network.js built them, byte for byte.

const ETHERTYPE_IPV4: u16 = 0x0800;
const ETHERTYPE_ARP: u16 = 0x0806;
const IPV4_PROTO_ICMP: u8 = 1;
const IPV4_PROTO_TCP: u8 = 6;
const IPV4_PROTO_UDP: u8 = 17;
const ETH_HEADER_SIZE: usize = 14;
const IPV4_HEADER_SIZE: usize = 20;
const UDP_HEADER_SIZE: usize = 8;
const DHCP_MAGIC_COOKIE: u32 = 0x63825363;
const V86_ASCII: [u8; 3] = [118, 56, 54];

/// net_handle's answers besides a reply's length
pub const NET_NONE: i32 = 0;
pub const NET_DOH: i32 = -2;

#[derive(Clone, Copy)]
struct Config {
    router_mac: [u8; 6],
    router_ip: [u8; 4],
    vm_ip: [u8; 4],
    masquerade: bool,
    dns_static: bool,
    mtu: usize,
}

static mut CONFIG: [Config; 2] =
    [Config { router_mac: [0; 6], router_ip: [0; 4], vm_ip: [0; 4], masquerade: true, dns_static: true, mtu: 1500 }; 2];
static mut INPUT: Vec<u8> = Vec::new();
static mut OUTPUT: Vec<u8> = Vec::new();

/// An adapter's settings (its id: 0 or 1): the router's MAC address (two words, big-endian), the router's and the
/// guest's IPv4 addresses, whether it masquerades, whether DNS has static answers (else DNS over HTTPS), its MTU
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn net_configure(
    id: i32,
    mac_high: u32,
    mac_low: u32,
    router_ip: u32,
    vm_ip: u32,
    masquerade: bool,
    dns_static: bool,
    mtu: i32,
) {
    let c = &mut CONFIG[id as usize & 1];
    let mac = (mac_high as u64) << 16 | (mac_low as u64 & 0xFFFF);
    c.router_mac.copy_from_slice(&mac.to_be_bytes()[2..]);
    c.router_ip = router_ip.to_be_bytes();
    c.vm_ip = vm_ip.to_be_bytes();
    c.masquerade = masquerade;
    c.dns_static = dns_static;
    c.mtu = if mtu > 0 { mtu as usize } else { 1500 };
}

/// Room for a frame of `length` bytes (net_handle's, or net_udp_reply's payload)
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn net_input(length: u32) -> u32 {
    INPUT.clear();
    INPUT.resize(length as usize, 0);
    INPUT.as_mut_ptr() as u32
}

/// The reply that net_handle or net_udp_reply built
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn net_output() -> u32 { OUTPUT.as_ptr() as u32 }

/// A frame from the guest, at net_input: the length of the reply at net_output, NET_NONE, or what JavaScript answers
/// (NET_DOH; TCP: net_tcp.rs, its frames to JavaScript as events). `now`: the host's time in milliseconds since 1970 (NTP)
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn net_handle(id: i32, now: f64) -> i32 {
    let c = CONFIG[id as usize & 1];
    OUTPUT.clear();
    let reply = handle(&c, &INPUT, now);
    match reply {
        Handled::Reply(frame) => {
            OUTPUT = frame;
            OUTPUT.len() as i32
        },
        Handled::None => NET_NONE,
        Handled::Tcp => {
            // (a copy: JavaScript's handlers write to INPUT)
            let frame = INPUT.clone();
            crate::net_tcp::input(id & 1, c.router_mac, &frame);
            NET_NONE
        },
        Handled::Doh => NET_DOH,
    }
}

/// A UDP reply to the frame at net_input (from port `sport` of the router to the sender), with `payload_length` bytes
/// after the frame there (an answer from DNS over HTTPS): its length at net_output
#[no_mangle]
#[allow(static_mut_refs)]
pub unsafe fn net_udp_reply(id: i32, frame_length: u32, sport: u32) -> i32 {
    let c = CONFIG[id as usize & 1];
    let (frame, payload) = INPUT.split_at((frame_length as usize).min(INPUT.len()));
    if frame.len() < ETH_HEADER_SIZE + IPV4_HEADER_SIZE + UDP_HEADER_SIZE {
        return 0;
    }
    let ip = &frame[ETH_HEADER_SIZE..];
    let ihl = (ip[0] & 0x0F) as usize * 4;
    let udp = &ip[ihl.min(ip.len())..];
    if udp.len() < 2 {
        return 0;
    }
    let dport = be16(udp, 0);
    let out = udp_frame(&c, arr6(&frame[6..12]), c.router_ip, arr4(&ip[12..16]), sport as u16, dport, payload);
    match out {
        Some(frame) => {
            OUTPUT = frame;
            OUTPUT.len() as i32
        },
        None => 0,
    }
}

/// An adapter's MTU
#[allow(static_mut_refs)]
pub unsafe fn mtu(id: i32) -> usize { CONFIG[id as usize & 1].mtu }

/// An adapter's router MAC address, router IPv4 address and the guest's
#[allow(static_mut_refs)]
pub unsafe fn addresses(id: i32) -> ([u8; 6], [u8; 4], [u8; 4]) {
    let c = &CONFIG[id as usize & 1];
    (c.router_mac, c.router_ip, c.vm_ip)
}

/// The bytes at net_input
#[allow(static_mut_refs)]
pub unsafe fn input() -> &'static [u8] { &INPUT }

enum Handled {
    Reply(Vec<u8>),
    None,
    Tcp,
    Doh,
}

fn be16(b: &[u8], at: usize) -> u16 { u16::from_be_bytes([b[at], b[at + 1]]) }
fn be32(b: &[u8], at: usize) -> u32 { u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) }
fn arr4(b: &[u8]) -> [u8; 4] { [b[0], b[1], b[2], b[3]] }
fn arr6(b: &[u8]) -> [u8; 6] { [b[0], b[1], b[2], b[3], b[4], b[5]] }
fn iptolong(ip: [u8; 4]) -> u32 { u32::from_be_bytes(ip) }

/// JavaScript's TextDecoder (UTF-8, a byte order mark dropped, invalid sequences replaced) and TextEncoder: what a
/// string made of these bytes encodes to
fn utf8_round_trip(bytes: &[u8]) -> Vec<u8> {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned().into_bytes()
}

/// The internet checksum of `data`, started at `sum` (RFC 1071)
pub fn checksum(data: &[u8], sum: u32) -> u16 {
    let mut sum = sum;
    for pair in data.chunks(2) {
        sum += (pair[0] as u32) << 8 | pair.get(1).copied().unwrap_or(0) as u32;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !sum as u16
}

/// An Ethernet frame (with an IPv4 packet of `proto` and this payload, or `payload` being an ARP packet)
fn eth_frame(dest: [u8; 6], src: [u8; 6], ethertype: u16, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(ETH_HEADER_SIZE + payload.len());
    f.extend_from_slice(&dest);
    f.extend_from_slice(&src);
    f.extend_from_slice(&ethertype.to_be_bytes());
    f.extend_from_slice(payload);
    f
}

fn ipv4_packet(proto: u8, src: [u8; 4], dest: [u8; 4], payload: &[u8]) -> Vec<u8> {
    let len = IPV4_HEADER_SIZE + payload.len();
    let mut p = vec![0u8; IPV4_HEADER_SIZE];
    p[0] = 4 << 4 | 5;
    p[2..4].copy_from_slice(&(len as u16).to_be_bytes());
    // (DF)
    p[6] = 2 << 5;
    p[8] = 32;
    p[9] = proto;
    p[12..16].copy_from_slice(&src);
    p[16..20].copy_from_slice(&dest);
    let sum = checksum(&p, 0);
    p[10..12].copy_from_slice(&sum.to_be_bytes());
    p.extend_from_slice(payload);
    p
}

/// A UDP datagram in an IPv4 packet in an Ethernet frame from the router (None: more than the MTU allows)
fn udp_frame(c: &Config, dest_mac: [u8; 6], src: [u8; 4], dest: [u8; 4], sport: u16, dport: u16, data: &[u8]) -> Option<Vec<u8>> {
    if IPV4_HEADER_SIZE + UDP_HEADER_SIZE + data.len() > c.mtu {
        return None;
    }
    let total = UDP_HEADER_SIZE + data.len();
    let mut u = Vec::with_capacity(total);
    u.extend_from_slice(&sport.to_be_bytes());
    u.extend_from_slice(&dport.to_be_bytes());
    u.extend_from_slice(&(total as u16).to_be_bytes());
    u.extend_from_slice(&[0, 0]);
    u.extend_from_slice(data);
    let pseudo = (src[0] as u32) << 8 | src[1] as u32;
    let pseudo = pseudo + ((src[2] as u32) << 8 | src[3] as u32);
    let pseudo = pseudo + ((dest[0] as u32) << 8 | dest[1] as u32);
    let pseudo = pseudo + ((dest[2] as u32) << 8 | dest[3] as u32);
    let pseudo = pseudo + IPV4_PROTO_UDP as u32 + total as u32;
    let sum = checksum(&u, pseudo);
    u[6..8].copy_from_slice(&sum.to_be_bytes());
    Some(eth_frame(dest_mac, c.router_mac, ETHERTYPE_IPV4, &ipv4_packet(IPV4_PROTO_UDP, src, dest, &u)))
}

fn handle(c: &Config, data: &[u8], now: f64) -> Handled {
    if data.len() < ETH_HEADER_SIZE {
        return Handled::None;
    }
    let eth_src = arr6(&data[6..12]);
    let ethertype = be16(data, 12);
    let payload = &data[ETH_HEADER_SIZE..];
    if ethertype == ETHERTYPE_IPV4 {
        if payload.len() < IPV4_HEADER_SIZE {
            return Handled::None;
        }
        let ihl = (payload[0] & 0x0F) as usize * 4;
        let len = be16(payload, 2) as usize;
        let proto = payload[9];
        let src = arr4(&payload[12..16]);
        let dest = arr4(&payload[16..20]);
        let end = len.min(payload.len());
        let ipdata = if ihl <= end { &payload[ihl..end] } else { &[][..] };
        match proto {
            IPV4_PROTO_TCP => Handled::Tcp,
            IPV4_PROTO_UDP => udp(c, eth_src, src, dest, ipdata, now),
            IPV4_PROTO_ICMP if ipdata.len() >= 4 && ipdata[0] == 8 => {
                // ping: an echo reply with its code and data
                let mut icmp = vec![0, ipdata[1], 0, 0];
                icmp.extend_from_slice(&ipdata[4..]);
                if IPV4_HEADER_SIZE + icmp.len() > c.mtu {
                    return Handled::None;
                }
                let sum = checksum(&icmp, 0);
                icmp[2..4].copy_from_slice(&sum.to_be_bytes());
                Handled::Reply(eth_frame(eth_src, c.router_mac, ETHERTYPE_IPV4, &ipv4_packet(IPV4_PROTO_ICMP, dest, src, &icmp)))
            },
            _ => Handled::None,
        }
    }
    else if ethertype == ETHERTYPE_ARP {
        if payload.len() < 28 || be16(payload, 6) != 1 || be16(payload, 2) != ETHERTYPE_IPV4 {
            return Handled::None;
        }
        // who has: answered for the router's subnet (not the DHCP clients' addresses), or anywhere when masquerading
        let spa = arr4(&payload[14..18]);
        let tpa = arr4(&payload[24..28]);
        let packet_subnet = iptolong(tpa) & 0xFFFFFF00;
        let router_subnet = iptolong(c.router_ip) & 0xFFFFFF00;
        if !c.masquerade && packet_subnet != router_subnet {
            return Handled::None;
        }
        if packet_subnet == router_subnet && tpa[3] > 99 {
            return Handled::None;
        }
        let mut arp = vec![0, 1, 0x08, 0x00, 6, 4, 0, 2];
        arp.extend_from_slice(&c.router_mac);
        arp.extend_from_slice(&tpa);
        arp.extend_from_slice(&eth_src);
        arp.extend_from_slice(&spa);
        Handled::Reply(eth_frame(eth_src, c.router_mac, ETHERTYPE_ARP, &arp))
    }
    else {
        Handled::None
    }
}

fn udp(c: &Config, eth_src: [u8; 6], src: [u8; 4], dest: [u8; 4], ipdata: &[u8], now: f64) -> Handled {
    if ipdata.len() < UDP_HEADER_SIZE {
        return Handled::None;
    }
    let sport = be16(ipdata, 0);
    let dport = be16(ipdata, 2);
    let data = &ipdata[UDP_HEADER_SIZE..];
    let reply = if dport == 67 || sport == 67 {
        dhcp(c, data).and_then(|d| udp_frame(c, eth_src, c.router_ip, c.vm_ip, 67, 68, &d))
    }
    else if dport == 53 || sport == 53 {
        if !c.dns_static {
            // (an incomplete question was dropped before too)
            return if dns_questions(data).is_some() { Handled::Doh } else { Handled::None };
        }
        dns_static(data).and_then(|d| udp_frame(c, eth_src, c.router_ip, src, 53, sport, &d))
    }
    else if dport == 123 {
        ntp(data, now).and_then(|d| udp_frame(c, eth_src, dest, src, 123, sport, &d))
    }
    else if dport == 8 {
        // the echo port: the data as text
        udp_frame(c, eth_src, dest, src, dport, sport, &utf8_round_trip(data))
    }
    else {
        None
    };
    match reply {
        Some(frame) => Handled::Reply(frame),
        None => Handled::None,
    }
}

/// A DHCP offer (to a discover) or acknowledgement (to a request), or None for a message too short
fn dhcp(c: &Config, data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 240 {
        return None;
    }
    let mut op = data[0];
    // the options as fake_network.js split them (a length past the end: an empty one, and the end of them)
    let options = &data[240..];
    let mut message_type = None;
    let mut i = 0;
    while i < options.len() {
        let start = i;
        if options[i] == 0 {
            i += 1;
            continue;
        }
        i += 1;
        let Some(&len) = options.get(i)
        else {
            break;
        };
        i += len as usize + 1;
        let option = &options[start..(start + len as usize + 2).min(options.len())];
        if message_type.is_none() && option[0] == 53 {
            message_type = Some(option.get(2).copied());
        }
    }
    // (udhcpc's requests have op 1: the message type tells)
    if message_type == Some(Some(3)) {
        op = 3;
    }
    let mut out = vec![0u8; 240];
    let mut opts: Vec<u8> = Vec::new();
    if op == 1 {
        out[0] = 2;
        opts.extend_from_slice(&[53, 1, 2]);
    }
    if op == 3 {
        out[0] = 2;
        opts.extend_from_slice(&[53, 1, 5]);
        // lease time
        opts.extend_from_slice(&[51, 4, 8, 0, 0, 0]);
    }
    let r = c.router_ip;
    opts.extend_from_slice(&[1, 4, 255, 255, 255, 0]);
    if c.masquerade {
        opts.extend_from_slice(&[3, 4, r[0], r[1], r[2], r[3]]);
        opts.extend_from_slice(&[6, 4, r[0], r[1], r[2], r[3]]);
    }
    opts.extend_from_slice(&[54, 4, r[0], r[1], r[2], r[3]]);
    opts.extend_from_slice(&[60, 3, V86_ASCII[0], V86_ASCII[1], V86_ASCII[2]]);
    opts.extend_from_slice(&[255, 0]);
    out[1] = 1;
    out[2] = 6;
    out[4..8].copy_from_slice(&data[4..8]);
    out[16..20].copy_from_slice(&c.vm_ip);
    out[20..24].copy_from_slice(&r);
    out[24..28].copy_from_slice(&r);
    out[28..44].copy_from_slice(&data[28..44]);
    out[236..240].copy_from_slice(&DHCP_MAGIC_COOKIE.to_be_bytes());
    out.extend_from_slice(&opts);
    Some(out)
}

/// A DNS message's id and questions (each name's labels as JavaScript's text, its type and class), or None when it
/// ends early (its answers are read too: a short one drops the message, as before)
fn dns_questions(data: &[u8]) -> Option<(u16, Vec<(Vec<Vec<u8>>, u16, u16)>)> {
    if data.len() < 12 {
        return None;
    }
    let id = be16(data, 0);
    let qdcount = be16(data, 4);
    let ancount = be16(data, 6);
    let mut offset = 12;
    let read_name = |offset: &mut usize| -> Option<Vec<Vec<u8>>> {
        let mut labels = Vec::new();
        loop {
            let len = *data.get(*offset)? as usize;
            let start = (*offset + 1).min(data.len());
            let end = (*offset + 1 + len).min(data.len());
            labels.push(utf8_round_trip(&data[start..end]));
            *offset += len + 1;
            if len == 0 {
                return Some(labels);
            }
        }
    };
    let mut questions = Vec::new();
    for _ in 0..qdcount {
        let name = read_name(&mut offset)?;
        if offset + 4 > data.len() {
            return None;
        }
        questions.push((name, be16(data, offset), be16(data, offset + 2)));
        offset += 4;
    }
    for _ in 0..ancount {
        read_name(&mut offset)?;
        if offset + 10 > data.len() {
            return None;
        }
        let rdlen = be16(data, offset + 8) as usize;
        offset += 10 + rdlen;
    }
    Some((id, questions))
}

/// The static DNS answer: every A question resolves to 192.168.87.1
fn dns_static(data: &[u8]) -> Option<Vec<u8>> {
    let (id, questions) = dns_questions(data)?;
    let answers: Vec<_> = questions.iter().filter(|q| q.1 == 1).collect();
    let mut out = Vec::new();
    out.extend_from_slice(&id.to_be_bytes());
    // response, recursion desired and available
    out.extend_from_slice(&0x8180u16.to_be_bytes());
    out.extend_from_slice(&(questions.len() as u16).to_be_bytes());
    out.extend_from_slice(&(answers.len() as u16).to_be_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    let put_name = |out: &mut Vec<u8>, name: &Vec<Vec<u8>>| {
        for label in name {
            // (a label's length in a byte, as fake_network.js wrote it)
            out.push(label.len() as u8);
            out.extend_from_slice(label);
        }
    };
    for (name, ty, class) in &questions {
        put_name(&mut out, name);
        out.extend_from_slice(&ty.to_be_bytes());
        out.extend_from_slice(&class.to_be_bytes());
    }
    for (name, ty, class) in answers {
        put_name(&mut out, name);
        out.extend_from_slice(&ty.to_be_bytes());
        out.extend_from_slice(&class.to_be_bytes());
        out.extend_from_slice(&600u32.to_be_bytes());
        out.extend_from_slice(&4u16.to_be_bytes());
        out.extend_from_slice(&[192, 168, 87, 1]);
    }
    Some(out)
}

/// The NTP answer at `now` (milliseconds since 1970): server mode, stratum 2
fn ntp(data: &[u8], now: f64) -> Option<Vec<u8>> {
    if data.len() < 48 {
        return None;
    }
    // (1900 to 1970, in milliseconds)
    let now_n = now + 2208988800000.0;
    let seconds = (now_n / 1000.0) as u64 as u32;
    let fraction = (4294967296.0 * ((now_n % 1000.0) / 1000.0)) as u64 as u32;
    let mut out = data[..48].to_vec();
    out[0] = 4 << 3 | 4;
    out[1] = 2;
    out[2] = 10;
    out.copy_within(40..48, 24);
    out[32..36].copy_from_slice(&seconds.to_be_bytes());
    out[36..40].copy_from_slice(&fraction.to_be_bytes());
    out[40..44].copy_from_slice(&seconds.to_be_bytes());
    out[44..48].copy_from_slice(&fraction.to_be_bytes());
    Some(out)
}
