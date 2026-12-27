import mdns from 'multicast-dns';
import { isIPv4 } from 'node:net';

// Rust supplies only active physical Wi-Fi/Ethernet networks. Keep the multicast
// group and outbound TCP sockets on the same interface as the local listener.
export const offers = '_pulse-offer._tcp.local';
export const links = '_pulse-edit._tcp.local';
export function local(network, address) {
  if (!isIPv4(address)) return false;
  const ip = address.split('.').map(Number);
  const own = network.address.split('.').map(Number);
  const mask = network.mask.split('.').map(Number);
  return ip.every((byte, i) => (byte & mask[i]) === (own[i] & mask[i]));
}

export function discover(network, fail) {
  const dns = mdns({ interface: network.address, bind: '0.0.0.0' });
  dns.on('error', fail);
  return {
    close: () => dns.destroy(),
    advertise(type, id, port, alias) {
      const service = id + '.' + type;
      const target = 'pulse-' + id + '.local';
      const records = [
        { name: type, type: 'PTR', data: service },
        { name: service, type: 'SRV', flush: true, data: { port, target } },
        { name: service, type: 'TXT', flush: true, data: alias ? ['v=2', 'name=' + alias] : [''] },
        { name: target, type: 'A', flush: true, data: network.address },
      ];
      const announce = (ttl = 120) => dns.respond(records.map(r => ({ ...r, ttl })));
      function query(packet, source) {
        if (local(network, source.address) && packet.questions.some(q =>
            records.some(r => q.name.toLowerCase() === r.name && (q.type === 'ANY' || q.type === r.type))))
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
      const instance = channel + '.' + links;
      let target, port;
      function response(packet, source) {
        if (!local(network, source.address)) return;
        const records = [...packet.answers, ...packet.additionals].filter(r => r.ttl);
        const srv = records.find(r => r.type === 'SRV' && r.name.toLowerCase() === instance);
        if (srv?.data.port && srv.data.target.toLowerCase().endsWith('.local')) {
          target = srv.data.target.toLowerCase();
          port = srv.data.port;
        }
        if (!target) return;
        const address = records.find(r => r.type === 'A' && r.name.toLowerCase() === target &&
          local(network, r.data));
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
