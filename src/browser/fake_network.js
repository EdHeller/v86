/* For the complete TCP state diagram see:
 *
 *   https://en.wikipedia.org/wiki/File:Tcp_state_diagram_fixed_new.svg
 *
 * State TIME_WAIT is not needed, we can skip it and transition directly to CLOSED instead.
 */
export const TCP_STATE_CLOSED = "closed";
export const TCP_STATE_SYN_RECEIVED = "syn-received";
export const TCP_STATE_SYN_SENT = "syn-sent";
export const TCP_STATE_SYN_PROBE = "syn-probe";
//const TCP_STATE_LISTEN = "listen";
export const TCP_STATE_ESTABLISHED = "established";
export const TCP_STATE_FIN_WAIT_1 = "fin-wait-1";
export const TCP_STATE_CLOSE_WAIT = "close-wait";
export const TCP_STATE_FIN_WAIT_2 = "fin-wait-2";
export const TCP_STATE_LAST_ACK = "last-ack";
export const TCP_STATE_CLOSING = "closing";
//const TCP_STATE_TIME_WAIT = "time-wait";

// source: RFC6335, 6. Port Number Ranges
const TCP_DYNAMIC_PORT_START = 49152;
const TCP_DYNAMIC_PORT_END   = 65535;
const TCP_DYNAMIC_PORT_RANGE = TCP_DYNAMIC_PORT_END - TCP_DYNAMIC_PORT_START;

const ETH_HEADER_SIZE     = 14;
const UDP_HEADER_SIZE     = 8;

const DEFAULT_DOH_SERVER = "cloudflare-dns.com";

// net_handle's answer (src/rust/net.rs) besides a reply's length: DNS over HTTPS
const NET_DOH = -2;

/**
 * DNS over HTTPS: the question goes to the DoH server, its answer back from the router (the frame: the core's)
 * @param {Uint8Array} frame the guest's
 * @param {Uint8Array} question the UDP payload
 */
function handle_fake_dns_doh(frame, question, adapter)
{
    frame = new Uint8Array(frame);
    const fetch_url = `https://${adapter.doh_server || DEFAULT_DOH_SERVER}/dns-query`;
    const fetch_opts = {
        method: "POST",
        headers: [["content-type", "application/dns-message"]],
        body: new Uint8Array(question),
    };
    fetch(fetch_url, fetch_opts).then(async (resp) => {
        const answer = new Uint8Array(await resp.arrayBuffer());
        const x = adapter.net_core;
        const at = x["net_input"](frame.length + answer.length) >>> 0;
        const input = new Uint8Array(x["memory"].buffer, at, frame.length + answer.length);
        input.set(frame);
        input.set(answer, frame.length);
        const length = x["net_udp_reply"](adapter.id || 0, frame.length, 53);
        if(length > 0) adapter.receive(new Uint8Array(x["memory"].buffer, x["net_output"]() >>> 0, length));
    });
    return true;
}

/**
 * A frame from the guest. ARP, ping, DHCP, NTP, static DNS and the UDP echo port are answered in the core
 * (src/rust/net.rs, net_handle), TCP too (src/rust/net_tcp.rs: its events, tcp_core_event); DNS over HTTPS here.
 * @param {Uint8Array} data
 */
export function handle_fake_networking(data, adapter) {
    const x = net_core(adapter);
    const at = x["net_input"](data.length) >>> 0;
    new Uint8Array(x["memory"].buffer, at, data.length).set(data);
    const result = x["net_handle"](adapter.id || 0, Date.now());
    if(result > 0)
    {
        adapter.receive(new Uint8Array(x["memory"].buffer, x["net_output"]() >>> 0, result));
    }
    else if(result === NET_DOH)
    {
        // (the UDP payload: after the IPv4 header and the UDP header, as far as the IPv4 length goes)
        const ip_start = ETH_HEADER_SIZE, ihl = (data[ip_start] & 0x0F) * 4;
        const ip_end = ip_start + Math.min((data[ip_start + 2] << 8 | data[ip_start + 3]), data.length - ip_start);
        handle_fake_dns_doh(data, data.subarray(Math.min(ip_start + ihl + UDP_HEADER_SIZE, ip_end), ip_end), adapter);
    }
}

/**
 * The core's exports, configured for the adapter (src/rust/net.rs)
 */
function net_core(adapter)
{
    const x = adapter.net_core;
    const mac = adapter.router_mac, ip = a => (a[0] << 24 | a[1] << 16 | a[2] << 8 | a[3]) >>> 0;
    x["net_configure"](adapter.id || 0, (mac[0] << 24 | mac[1] << 16 | mac[2] << 8 | mac[3]) >>> 0, mac[4] << 8 | mac[5],
        ip(adapter.router_ip), ip(adapter.vm_ip), !!adapter.masquerade, adapter.dns_method === "static", adapter.mtu || 0);
    return x;
}

const TCP_STATES = [
    TCP_STATE_CLOSED, TCP_STATE_SYN_RECEIVED, TCP_STATE_SYN_SENT, TCP_STATE_SYN_PROBE, TCP_STATE_ESTABLISHED,
    TCP_STATE_FIN_WAIT_1, TCP_STATE_CLOSE_WAIT, TCP_STATE_FIN_WAIT_2, TCP_STATE_LAST_ACK, TCP_STATE_CLOSING,
];

const TCP_EVENT_FRAME = 0;
const TCP_EVENT_NEW = 1;
const TCP_EVENT_CONNECT = 2;
const TCP_EVENT_PROBE = 3;
const TCP_EVENT_DATA = 4;
const TCP_EVENT_SHUTDOWN = 5;
const TCP_EVENT_CLOSE = 6;
const TCP_EVENT_RELEASE = 7;

/**
 * Something from the core's TCP (src/rust/net_tcp.rs) for one of the adapter's connections (its handle: id)
 * @param {Object} adapter
 * @param {number} id
 * @param {number} kind
 * @param {Uint8Array} data in the core's memory
 */
export function tcp_core_event(adapter, id, kind, data)
{
    if(kind === TCP_EVENT_FRAME)
    {
        adapter.receive(data);
        return;
    }
    if(kind === TCP_EVENT_NEW)
    {
        // a SYN from the guest: the frame
        const frame = new Uint8Array(data);
        const ip_start = ETH_HEADER_SIZE, tcp_start = ip_start + (frame[ip_start] & 0x0F) * 4;
        const packet = {
            eth: { dest: frame.subarray(0, 6), src: frame.subarray(6, 12) },
            ipv4: { src: frame.subarray(ip_start + 12, ip_start + 16), dest: frame.subarray(ip_start + 16, ip_start + 20) },
            tcp: {
                sport: frame[tcp_start] << 8 | frame[tcp_start + 1],
                dport: frame[tcp_start + 2] << 8 | frame[tcp_start + 3],
            },
        };
        const conn = new TCPConnection(adapter, id);
        conn.tuple = `${packet.ipv4.src.join(".")}:${packet.tcp.sport}:${packet.ipv4.dest.join(".")}:${packet.tcp.dport}`;
        conn.hsrc = packet.eth.dest;
        conn.psrc = packet.ipv4.dest;
        conn.sport = packet.tcp.dport;
        conn.hdest = packet.eth.src;
        conn.dport = packet.tcp.sport;
        conn.pdest = packet.ipv4.src;
        conn.last = packet;
        adapter.tcp_conn[id] = conn;

        adapter.bus.pair.send("tcp-connection", conn);
        if(adapter.on_tcp_connection) {
            adapter.on_tcp_connection(conn, packet);
        }
        return;
    }
    const conn = adapter.tcp_conn[id];
    if(!conn) return;
    switch(kind)
    {
        case TCP_EVENT_CONNECT:
            conn.emit("connect");
            break;
        case TCP_EVENT_PROBE:
            conn.emit("probe", !!data[0]);
            break;
        case TCP_EVENT_DATA:
            conn.emit("data", data.slice());
            break;
        case TCP_EVENT_SHUTDOWN:
            conn.on_shutdown();
            break;
        case TCP_EVENT_CLOSE:
            conn.on_close();
            break;
        case TCP_EVENT_RELEASE:
            delete adapter.tcp_conn[id];
            break;
    }
}

export function fake_tcp_connect(dport, adapter)
{
    const x = net_core(adapter);
    const sport_0 = (Math.random() * TCP_DYNAMIC_PORT_RANGE) | 0;
    const mac = adapter.vm_mac;
    const id = x["net_tcp_connect"](adapter.id || 0, dport, sport_0,
        (mac[0] << 24 | mac[1] << 16 | mac[2] << 8 | mac[3]) >>> 0, mac[4] << 8 | mac[5]);
    if(id < 0) {
        throw new Error("pool of dynamic TCP port numbers exhausted, connection aborted");
    }
    const conn = new TCPConnection(adapter, id);
    conn.sport = x["net_tcp_port"](id);
    conn.dport = dport;
    conn.tuple = `${adapter.vm_ip.join(".")}:${dport}:${adapter.router_ip.join(".")}:${conn.sport}`;
    conn.hsrc = adapter.router_mac;
    conn.psrc = adapter.router_ip;
    conn.hdest = adapter.vm_mac;
    conn.pdest = adapter.vm_ip;
    adapter.tcp_conn[id] = conn;
    return conn;
}

export function fake_tcp_probe(dport, adapter) {
    return new Promise((res, rej) => {
        let handle = fake_tcp_connect(dport, adapter);
        handle.state = TCP_STATE_SYN_PROBE;
        handle.on("probe", res);
    });
}

/**
 * A TCP connection of the emulated network: its state machine is the core's (src/rust/net_tcp.rs, by its handle)
 * @constructor
 * @param {Object} adapter
 * @param {number} id
 */
export function TCPConnection(adapter, id)
{
    this.net = adapter; // The adapter is stored here
    this.id = id;
    this.events_handlers = {};
}

Object.defineProperty(TCPConnection.prototype, "state", {
    /** @this {TCPConnection} */
    get: function() { return TCP_STATES[this.net.net_core["net_tcp_state"](this.id)]; },
    /** @this {TCPConnection} @param {string} state */
    set: function(state) { this.net.net_core["net_tcp_set_state"](this.id, TCP_STATES.indexOf(state)); },
});

TCPConnection.prototype.on = function(event, handler) {
    this.events_handlers[event] = handler;
};

TCPConnection.prototype.emit = function(event, ...args) {
    if(!this.events_handlers[event]) return;
    this.events_handlers[event].apply(this, args);
};

/**
 * @param {Object=} packet the SYN (default: the last segment)
 */
TCPConnection.prototype.accept = function(packet=undefined) {
    const x = net_core(this.net);
    if(packet && packet.tcp && packet.tcp.seq !== undefined) {
        x["net_tcp_accept"](this.id, true, packet.tcp.seq, packet.tcp.winsize);
    }
    else {
        x["net_tcp_accept"](this.id, false, 0, 0);
    }
};

/**
 * @param {Uint8Array} data
 * @param {boolean=} pump
 */
TCPConnection.prototype.write = function(data, pump=true) {
    const x = net_core(this.net);
    const at = x["net_input"](data.length) >>> 0;
    new Uint8Array(x["memory"].buffer, at, data.length).set(data);
    x["net_tcp_write"](this.id, data.length, pump);
};

/**
 * @param {!Array<Uint8Array>} data_array
 */
TCPConnection.prototype.writev = function(data_array) {
    for(const data of data_array) {
        this.write(data, false);
    }
    this.pump();
};

TCPConnection.prototype.close = function() {
    net_core(this.net)["net_tcp_close"](this.id);
};

TCPConnection.prototype.on_shutdown = function() {
    this.emit("shutdown");
    // forward FIN event from guest device to network adapter
};

TCPConnection.prototype.on_close = function() {
    this.emit("close");
    // forward RST event from guest device to network adapter
};

TCPConnection.prototype.release = function() {
    net_core(this.net)["net_tcp_release"](this.id);
};

TCPConnection.prototype.pump = function() {
    net_core(this.net)["net_tcp_pump"](this.id);
};
