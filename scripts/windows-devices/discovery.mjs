import mdns from 'multicast-dns';
import { createSocket } from 'node:dgram';
import { isIPv4 } from 'node:net';

// Rust supplies only active physical Wi-Fi/Ethernet networks. Keep the multicast
// group and outbound TCP sockets on the same interface as the local listener.
export const offers = '_pulse-offer._tcp.local';
export const links = '_pulse-edit._tcp.local';
export function local(network, address) {
  if (!isIPv4(address)) return false;
  const ip = address.split('.').map(Number);
  if (
    ip[0] !== 10 &&
    !(ip[0] === 172 && ip[1] >= 16 && ip[1] <= 31) &&
    !(ip[0] === 192 && ip[1] === 168)
  )
    return false;
  const own = network.address.split('.').map(Number);
  const mask = network.mask.split('.').map(Number);
  return ip.every((byte, i) => (byte & mask[i]) === (own[i] & mask[i]));
}

export function discover(network, fail) {
  // Do not open a firewall listener until a link or visible offer needs it.
  // multicast-dns normally falls back to system multicast routing on error.
  // Join explicitly so a disappearing interface cannot leak to a VPN or bridge.
  let bus;
  function open() {
    if (bus) return bus;
    const socket = createSocket({ type: 'udp4', reuseAddr: true });
    socket.once('listening', () => {
      try {
        socket.setMulticastInterface(network.address);
        socket.addMembership('224.0.0.251', network.address);
        socket.setMulticastTTL(255);
      } catch {
        bus.destroy();
        fail();
      }
    });
    bus = mdns({ socket, multicast: false, bind: '0.0.0.0' });
    bus.on('error', fail);
    return bus;
  }
  return {
    close: () => bus?.destroy(),
    advertise(type, id, port, alias) {
      const dns = open();
      const service = id + '.' + type;
      const target = 'pulse-' + id + '.local';
      const records = [
        { name: type, type: 'PTR', data: service },
        { name: service, type: 'SRV', flush: true, data: { port, target } },
        { name: service, type: 'TXT', flush: true, data: alias ? ['v=2', 'name=' + alias] : [''] },
        { name: target, type: 'A', flush: true, data: network.address },
      ];
      const announce = (ttl = 120) => dns.respond(records.map((r) => ({ ...r, ttl })));
      function query(packet, source) {
        if (
          local(network, source.address) &&
          packet.questions.some((q) =>
            records.some(
              (r) => q.name.toLowerCase() === r.name && (q.type === 'ANY' || q.type === r.type),
            ),
          )
        )
          announce();
      }
      dns.on('query', query);
      announce();
      const timer = setTimeout(announce, 1000);
      return () => {
        clearTimeout(timer);
        dns.off('query', query);
        announce(0);
      };
    },
    // Only introductions need the client role. Discover exactly the channel
    // derived for that peer. DNS records supply locations, never credentials.
    browse(channel, found) {
      const dns = open();
      const instance = channel + '.' + links;
      let target, port;
      function response(packet, source) {
        if (!local(network, source.address)) return;
        const records = [...packet.answers, ...packet.additionals].filter((r) => r.ttl);
        const srv = records.find((r) => r.type === 'SRV' && r.name.toLowerCase() === instance);
        if (srv?.data.port && srv.data.target.toLowerCase().endsWith('.local')) {
          target = srv.data.target.toLowerCase();
          port = srv.data.port;
        }
        if (!target) return;
        const address = records.find(
          (r) => r.type === 'A' && r.name.toLowerCase() === target && local(network, r.data),
        );
        if (address) found(address.data, port);
        else if (srv) dns.query(target, 'A');
      }
      dns.on('response', response);
      const query = () => dns.query(instance, 'SRV');
      query();
      const timer = setInterval(query, 4000);
      return () => {
        clearInterval(timer);
        dns.off('response', response);
      };
    },
  };
}
