// Optional LAN check. Launch the actual Swift Nearby transport as a synthetic
// phone. Confirm only a request with the exact session and code it received.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { networkInterfaces, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as wait } from 'node:timers/promises';
import { local } from './discovery.mjs';

const pulse = resolve(process.argv[2] ?? '../pulse');
const name = process.argv[3];
const lan = networkInterfaces()[name]?.find((item) => item.family === 'IPv4' && !item.internal);
if (
  process.platform !== 'darwin' ||
  !/^en\d+$/.test(name) ||
  !lan ||
  !local({ address: lan.address, mask: lan.netmask }, lan.address)
)
  throw new Error('Pass a Pulse checkout and a private Wi-Fi or Ethernet interface, such as en0.');
const networks = [{ name, address: lan.address, mask: lan.netmask }];
const root = mkdtempSync(join(tmpdir(), 'pulse-windows-interop-'));
const helper = join(root, 'nearby');
const key = [...randomBytes(32)];
const id = () => randomBytes(16).toString('hex');
const running = new Set();
const display = 'library/1/display/1/';
const circle = 'library/1/circle/1/';

function endpoint(exe, ...args) {
  const child = spawn(exe, args, { stdio: ['pipe', 'pipe', 'inherit'] });
  const exit = once(child, 'exit');
  const messages = [];
  const output = createInterface({ input: child.stdout });
  const drained = once(output, 'close');
  output.on('line', (line) => messages.push(JSON.parse(line)));
  const peer = {
    send: (op, fields) => child.stdin.write(JSON.stringify({ op, ...fields }) + '\n'),
    async get(label, match) {
      for (let attempt = 0; attempt < 600 && child.exitCode === null; attempt++) {
        const i = messages.findIndex(match);
        if (i !== -1) return messages.splice(i, 1)[0];
        await wait(40);
      }
      throw new Error('Timed out waiting for ' + label);
    },
    async close() {
      running.delete(peer);
      child.stdin.end();
      const timer = setTimeout(() => child.kill(), 5000);
      const [status] = await exit;
      clearTimeout(timer);
      assert.equal(status, 0);
      await drained;
      return messages;
    },
  };
  running.add(peer);
  return peer;
}

function desktop() {
  const pc = endpoint(process.execPath, 'target/windows-devices-test/devices.cjs');
  pc.send('init', { root, key, networks });
  return pc;
}

try {
  execFileSync(
    'swiftc',
    [
      '-swift-version',
      '5',
      '-D',
      'PULSE_DESKTOP',
      '-D',
      'PULSE_TEST',
      ...['Offers', 'Media', 'Routes', 'Transport'].map(
        (type) => 'modules/pulse-nearby/ios/Nearby' + type + '.swift',
      ),
      'modules/pulse-nearby/macos/main.swift',
      '-o',
      helper,
    ],
    { cwd: pulse },
  );
  const phone = endpoint(helper);
  let pc = desktop();
  async function offer(cancel) {
    const alias = 'Studio ' + id();
    const channel = id();
    pc.send('showDevice', { name: alias });
    phone.send('browseDevices', { channel });
    const { offers } = await phone.get(
      'discovery',
      (f) => f.session === channel && f.offers?.some((o) => o.name === alias),
    );
    phone.send('requestNearby', {
      channel,
      request: offers.find((o) => o.name === alias).id,
      name: 'Test phone',
    });
    const { deviceState } = await pc.get('consent', (f) => f.deviceState?.phase === 'request');
    const verify = await phone.get(
      'comparison',
      (f) => f.session === channel && f.type === 'verify',
    );
    assert.equal(deviceState.code, verify.code);
    assert.equal(deviceState.name, 'Test phone');
    assert.equal(deviceState.devices.length, 0);
    if (cancel) {
      pc.send('cancelDevice');
      await phone.get('decline', (f) => f.session === channel && f.type === 'declined');
      return;
    }
    pc.send('confirmDevice', { request: deviceState.request });
    const result = await phone.get(
      'approval',
      (f) => f.session === channel && f.type === 'invitation',
    );
    const [, link, secret] = result.invitation.split('.');
    return { id: id(), channel: link, secret, listen: false };
  }
  const send = (peer, data) => phone.send('send', { channel: peer.channel, data });
  async function receive(peer, prefix) {
    const event = await phone.get(
      prefix,
      (f) => f.channel === peer.channel && f.data?.startsWith(prefix),
    );
    return event.data.slice(prefix.length);
  }
  async function confirm(peer, enabled) {
    const host = await receive(peer, 'device/2/');
    send(peer, 'device/2/' + peer.id);
    for (const ack of ['ready', 'committed']) {
      assert.equal(await receive(peer, ack), '');
      send(peer, ack);
    }
    await pc.get('confirmed device', (f) =>
      f.deviceState?.devices.some((d) => d.id === peer.id && d.connected),
    );
    assert.deepEqual(JSON.parse(await receive(peer, display)), { type: 'available', enabled });
    return host;
  }
  await offer(true);
  const guest = await offer(false);
  phone.send('start', guest);
  const host = await confirm(guest, true);
  assert.equal(readFileSync(join(root, 'links.bin')).includes(guest.secret), false);
  const request = id();
  send(guest, display + JSON.stringify({ type: 'connect', request }));
  const { deviceRemote } = await pc.get('grant request', (f) => f.deviceRemote?.op === 'open');
  assert.deepEqual(deviceRemote, { op: 'open', link: guest.channel, request, interface: name });
  const grant = { host: '192.168.1.10', port: 4321, token: id() + id(), pin: id() + id() };
  pc.send('deviceRemoteReply', { link: guest.channel, request, grant });
  assert.deepEqual(JSON.parse(await receive(guest, display)), { type: 'ready', request, grant });

  // An introduced device that sorts before the PC asks the desktop to be the TLS client.
  const agreement = (...args) =>
    JSON.parse(execFileSync(helper, ['--device-agreement'], { input: JSON.stringify(args) }));
  const pcPublic = JSON.parse(await receive(guest, circle)).publicKey;
  send(guest, circle + JSON.stringify({ publicKey: agreement(id() + id()) }));
  const seed = id() + id();
  const tablet = { id: '00'.repeat(15) + '02', name: 'Test tablet', publicKey: agreement(seed) };
  send(guest, circle + JSON.stringify({ introduce: tablet }));
  const second = { id: tablet.id, listen: true, ...agreement(seed, tablet.id, pcPublic, host) };
  phone.send('start', second);
  assert.equal(await confirm(second, true), host);
  pc.send('unlinkDevice', { id: second.id });
  await pc.get(
    'second unlink',
    (f) => f.deviceRemote?.op === 'forget' && f.deviceRemote.link === second.channel,
  );
  phone.send('stop', { channel: second.channel });

  pc.send('setDeviceRemote', { id: guest.id, enabled: false });
  await pc.get('pause', (f) => f.deviceRemote?.op === 'close');
  assert.deepEqual(JSON.parse(await receive(guest, display)), {
    type: 'available',
    enabled: false,
  });
  await pc.close();
  pc = desktop();
  assert.equal(await confirm(guest, false), host);
  pc.send('setDeviceRemote', { id: guest.id, enabled: true });
  assert.deepEqual(JSON.parse(await receive(guest, display)), { type: 'available', enabled: true });
  pc.send('networks', { networks: [] });
  await pc.get('disconnect', (f) => f.deviceRemote?.op === 'close');
  await pc.get('offline', (f) =>
    f.deviceState?.devices.some((d) => d.id === guest.id && !d.connected),
  );
  pc.send('networks', { networks });
  assert.equal(await confirm(guest, true), host);
  pc.send('unlinkDevice', { id: guest.id });
  // Exit immediately after submitting an unlink. The final revocation must
  // still reach the host, and the link must stay gone after restarting.
  const finalMessages = await pc.close();
  assert.ok(
    finalMessages.some(
      (f) => f.deviceRemote?.op === 'forget' && f.deviceRemote.link === guest.channel,
    ),
  );
  pc = desktop();
  const { deviceState } = await pc.get('empty library', (f) => f.deviceState);
  assert.deepEqual(deviceState, { phase: 'idle', devices: [], error: null });
  console.log(
    'Swift and Windows service verified consent, remote grants, introduction, pause, restart and unlink.',
  );
} finally {
  await Promise.allSettled([...running].map((peer) => peer.close()));
  rmSync(root, { recursive: true, force: true });
}
