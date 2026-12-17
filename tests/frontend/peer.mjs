// The far end of a relayed wire for the Rust front end's tests (tests/frontend/net_relay.mjs, page_relay.mjs): a host
// 10.0.2.1 that answers the guest's ARP requests for it and its pings. peer(frame) returns its replies to a frame
// from the guest and counts what it answered.

const PEER_MAC = [0x52, 0x54, 0x00, 0x0a, 0x0b, 0x0c];
const PEER_IP = [10, 0, 2, 1];
const same = (a, b) => a.every((x, i) => x === b[i]);
export const counts = { arp_requests: 0, pings: 0 };

/**
 * @param {Uint8Array} frame
 * @returns {Uint8Array[]}
 */
export function peer(frame)
{
    const type = frame[12] << 8 | frame[13];
    if(type === 0x0806 && frame[21] === 1 && same(frame.subarray(38, 42), PEER_IP))
    {
        counts.arp_requests++;
        const reply = new Uint8Array(42);
        reply.set(frame.subarray(6, 12), 0);
        reply.set(PEER_MAC, 6);
        reply.set([0x08, 0x06, 0, 1, 0x08, 0, 6, 4, 0, 2], 12);
        reply.set(PEER_MAC, 22);
        reply.set(PEER_IP, 28);
        reply.set(frame.subarray(22, 32), 32);
        return [reply];
    }
    if(type === 0x0800 && frame[23] === 1 && same(frame.subarray(30, 34), PEER_IP))
    {
        const icmp = 14 + (frame[14] & 0x0F) * 4;
        if(frame[icmp] !== 8) return [];
        counts.pings++;
        const reply = frame.slice();
        reply.set(frame.subarray(6, 12), 0);
        reply.set(PEER_MAC, 6);
        reply.set(frame.subarray(30, 34), 26);
        reply.set(frame.subarray(26, 30), 30);
        reply[icmp] = 0;
        // (the type's 8 out of the checksum)
        let sum = (reply[icmp + 2] << 8 | reply[icmp + 3]) + 0x0800;
        sum = (sum & 0xFFFF) + (sum >> 16);
        reply[icmp + 2] = sum >> 8;
        reply[icmp + 3] = sum & 0xFF;
        return [reply];
    }
    return [];
}
