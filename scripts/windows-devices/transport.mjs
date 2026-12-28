import { EventEmitter } from 'node:events';
import { constants } from 'node:crypto';
import net from 'node:net';
import tls from 'node:tls';
import { randomId, validOfferName } from 'pulse-access';
import { discover, links, local, offers } from './discovery.mjs';
import { acceptOffer, frameSize } from './wire.mjs';

export const events = new EventEmitter();
const sessions = new Map();
const decoder = new TextDecoder('utf8', { fatal: true });
const maxFrame = 2 * 1024 * 1024;
let networks = [];
let offer;

// Never hand the negotiated capability to a peer from another interface.
export const channelInterface = (channel) => sessions.get(channel)?.network?.name;

function publish(lan, server, type, id, name, fail) {
  let unpublish,
    closed = false;
  server.on('error', fail);
  server.maxConnections = 8;
  server.listen({ host: lan.address, port: 0 }, () => {
    if (closed) return server.close();
    unpublish = lan.dns.advertise(type, id, server.address().port, name);
  });
  return () => {
    closed = true;
    unpublish?.();
    server.close();
  };
}

function finish(current, type) {
  if (!current || current !== offer) return;
  offer = undefined;
  clearTimeout(current.expiry);
  current.close();
  current.socket?.destroy();
  events.emit('offer', { session: current.session, type });
}

function receiveOffer(current, lan, socket) {
  if (current !== offer || current.socket || !local(lan, socket.remoteAddress))
    return socket.destroy();
  current.socket = socket;
  socket.on('error', () => socket.destroy());
  socket.on('close', () => {
    if (current.request) finish(current, 'ended');
    current.socket = undefined;
  });
  const timer = setTimeout(() => socket.destroy(), 12_000);
  socket.once('close', () => clearTimeout(timer));
  let handshake;
  socket.on('readable', () => {
    try {
      if (!handshake) {
        const commitment = socket.read(32);
        if (!commitment) return;
        handshake = acceptOffer(commitment, current.id, current.name);
        socket.write(handshake.host);
      }
      if (!current.request) {
        const message = socket.read(32 + frameSize);
        if (!message) return;
        const keys = handshake.verify(message.subarray(0, 32));
        const name = keys.open(message.subarray(32), 'name');
        if (!validOfferName(name)) throw new Error();
        clearTimeout(timer);
        current.close();
        current.request = randomId();
        current.keys = keys;
        events.emit('offer', {
          session: current.session,
          type: 'request',
          request: current.request,
          code: keys.code,
          name,
        });
      }
      const receipt = socket.read(frameSize);
      if (!receipt) return;
      if (!current.outcome || current.keys.open(receipt, 'receipt') !== 'received')
        throw new Error();
      finish(current, current.outcome);
    } catch {
      socket.destroy();
    }
  });
}

export function send(message) {
  const { op, channel, name } = message;
  if (op === 'offerDevice') {
    finish(offer, 'ended');
    if (!networks.length) {
      // Let startDevices finish setting the new offer before reporting failure.
      queueMicrotask(() => events.emit('offer', { type: 'error', session: channel }));
      return;
    }
    const registrations = [];
    const current = (offer = {
      id: randomId(),
      session: channel,
      name,
      close() {
        for (const close of registrations.splice(0)) close();
      },
      expiry: setTimeout(() => finish(current, 'ended'), 120_000),
    });
    for (const lan of networks) {
      const listener = net.createServer((socket) => receiveOffer(current, lan, socket));
      registrations.push(
        publish(lan, listener, offers, current.id, name, () => finish(current, 'error')),
      );
    }
    return;
  }
  if (!offer || channel !== offer.session) return;
  if (op === 'stopNearby') return finish(offer, 'ended');
  if (message.request !== offer.request || !offer.keys || offer.outcome) return;
  const approved = op === 'approveNearby';
  offer.outcome = approved ? 'sent' : 'ended';
  offer.socket.write(offer.keys.seal(approved ? message.invitation : '', 'answer'));
  const current = offer;
  current.socket.setTimeout(8000, () => finish(current, 'error'));
}

// TLS 1.2 PSK matches the mobile Nearby transport. No certificate fallback,
// ticket resumption, project media or bearer credentials over discovery.
const tlsOptions = {
  minVersion: 'TLSv1.2',
  maxVersion: 'TLSv1.2',
  ciphers: 'PSK-AES128-GCM-SHA256',
  secureOptions: constants.SSL_OP_NO_TICKET,
  handshakeTimeout: 10_000,
};

function attach(session, lan, socket) {
  const { channel } = session;
  if (
    sessions.get(channel) !== session ||
    !networks.includes(lan) ||
    session.socket ||
    !local(lan, socket.remoteAddress) ||
    socket.isSessionReused() ||
    socket.getCipher()?.name !== tlsOptions.ciphers
  )
    return socket.destroy();
  session.socket = socket;
  session.network = lan;
  socket.setKeepAlive(true, 15_000);
  socket.on('error', () => socket.destroy());
  socket.on('close', () => {
    if (session.socket !== socket) return;
    delete session.socket;
    delete session.network;
    events.emit('channel', { channel, type: 'close' });
  });
  let size;
  socket.on('readable', () => {
    while (session.socket === socket) {
      try {
        if (size === undefined) {
          const header = socket.read(4);
          if (!header) return;
          size = header.readUInt32BE();
          if (!size || size > maxFrame) throw new Error();
        }
        const body = socket.read(size);
        if (!body) return;
        size = undefined;
        events.emit('channel', { channel, type: 'message', data: decoder.decode(body) });
      } catch {
        return socket.destroy();
      }
    }
  });
  events.emit('channel', { channel, type: 'open' });
}

function connect(session, lan) {
  const { channel, psk, listen } = session;
  if (listen) {
    const server = tls.createServer(
      {
        ...tlsOptions,
        pskCallback: (_, identity) => (identity === channel ? psk : null),
      },
      (socket) => attach(session, lan, socket),
    );
    server.prependListener('connection', (socket) => {
      if (!local(lan, socket.remoteAddress) || session.socket) socket.destroy();
    });
    return publish(lan, server, links, channel, undefined, () => retry(session));
  }
  // Node's certificate authorization is inapplicable for PSK-only connections.
  // OpenSSL still verifies the PSK handshake before invoking the callback.
  let pending;
  const stop = lan.dns.browse(channel, (host, port) => {
    if (session.socket || pending) return;
    const socket = (pending = tls.connect(
      {
        ...tlsOptions,
        host,
        port,
        localAddress: lan.address,
        rejectUnauthorized: false,
        pskCallback: () => ({ identity: channel, psk }),
      },
      () => {
        clearTimeout(timer);
        pending = undefined;
        attach(session, lan, socket);
      },
    ));
    const timer = setTimeout(() => socket.destroy(), 10_000);
    socket.on('error', () => socket.destroy());
    socket.on('close', () => {
      clearTimeout(timer);
      if (pending === socket) pending = undefined;
    });
  });
  return () => {
    pending?.destroy();
    stop();
  };
}

function retry(session) {
  if (session.retry || sessions.get(session.channel) !== session) return;
  session.retry = setTimeout(() => {
    session.retry = undefined;
    for (const close of session.routes) close();
    session.routes = networks.map((lan) => connect(session, lan));
  }, 4000);
}

function disconnect(session) {
  clearTimeout(session.retry);
  session.retry = undefined;
  for (const close of session.routes) close();
  const socket = session.socket;
  if (!socket) return;
  delete session.socket;
  delete session.network;
  socket.end();
  setTimeout(() => socket.destroy(), 2000).unref();
  events.emit('channel', { channel: session.channel, type: 'close' });
}

export const deviceNearby = {
  available: true,
  subscribe(handler) {
    events.on('channel', handler);
    return () => events.off('channel', handler);
  },
  start(channel, secret, listen) {
    this.stop(channel);
    const session = { channel, psk: Buffer.from(secret, 'hex'), listen };
    sessions.set(channel, session);
    session.routes = networks.map((lan) => connect(session, lan));
  },
  stop(channel) {
    const session = sessions.get(channel);
    if (sessions.delete(channel)) disconnect(session);
  },
  send(channel, text) {
    const socket = sessions.get(channel)?.socket;
    if (!socket) throw new Error();
    const bytes = Buffer.from(text);
    if (bytes.length > maxFrame || socket.writableLength > 8 * maxFrame) return socket.destroy();
    const header = Buffer.alloc(4);
    header.writeUInt32BE(bytes.length);
    socket.write(Buffer.concat([header, bytes]));
  },
};

let refresh;
export function setNetworks(next) {
  clearTimeout(refresh);
  refresh = undefined;
  finish(offer, 'ended');
  for (const session of sessions.values()) disconnect(session);
  for (const lan of networks) lan.dns.close();
  networks = next.map((network) => {
    const lan = { ...network };
    lan.dns = discover(network, () => {
      if (!networks.includes(lan)) return;
      finish(offer, 'error');
      refresh ??= setTimeout(() => setNetworks(next), 5000);
    });
    return lan;
  });
  for (const session of sessions.values())
    session.routes = networks.map((lan) => connect(session, lan));
}

export function stop() {
  for (const channel of sessions.keys()) deviceNearby.stop(channel);
  setNetworks([]);
}
