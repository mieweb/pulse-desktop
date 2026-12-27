import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import {
  createHash,
  createPublicKey,
  diffieHellman,
  generateKeyPairSync,
  randomBytes,
} from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import test from 'node:test';
import { local } from './discovery.mjs';
import { acceptOffer, deviceAgreement, offerKeys, frameSize } from './wire.mjs';

test('the bundled service loads offline and refuses to replace an unreadable enrollment', (t) => {
  const root = mkdtempSync(join(tmpdir(), 'pulse-device-check-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const windows = process.platform === 'win32';
  const dir = resolve('target', windows ? 'windows-devices' : 'windows-devices-test');
  const exe = windows ? join(dir, 'node.exe') : process.execPath;
  const key = [...randomBytes(32)];
  function states() {
    const messages = [
      { root, key, networks: [] },
      { op: 'showDevice', name: 'My PC' },
    ];
    const result = spawnSync(exe, [join(dir, 'devices.cjs')], {
      input: messages.map((message) => JSON.stringify(message) + '\n').join(''),
      encoding: 'utf8',
      timeout: 8000,
    });
    assert.equal(result.status, 0, result.stderr);
    assert.ok(!result.stdout.includes(JSON.stringify(key)));
    return result.stdout
      .trim()
      .split('\n')
      .map((row) => JSON.parse(row).deviceState);
  }
  const output = states();
  assert.deepEqual(output[0], { phase: 'idle', devices: [], error: null });
  assert.ok(output.some((s) => s.phase === 'idle' && s.error));
  const corrupt = randomBytes(128);
  writeFileSync(join(root, 'links.bin'), corrupt);
  assert.ok(states().every((s) => s.error && !s.devices.length));
  assert.deepEqual(readFileSync(join(root, 'links.bin')), corrupt);
});

test('subnet eligibility for discovery and TLS', () => {
  const lan = { address: '192.168.10.44', mask: '255.255.255.128' };
  assert.ok(local(lan, '192.168.10.100'));
  assert.equal(local({ ...lan, mask: '255.0.0.0' }, '192.0.2.1'), false);
  for (const address of ['192.168.10.130', '127.0.0.1', '192.168.10', '::1', 'host.local'])
    assert.equal(local(lan, address), false);
});

test('matches the iOS and Android DeviceAgreement test vectors', () => {
  const a = '000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f';
  const b = '202122232425262728292a2b2c2d2e2f303132333435363738393a3b3c3d3e3f';
  const phone = '01'.repeat(16);
  const tablet = 'ab'.repeat(16);
  const ap = deviceAgreement.publicKey(a);
  const bp = deviceAgreement.publicKey(b);
  const pair = deviceAgreement.pair(a, phone, bp, tablet);
  assert.deepEqual(pair, {
    channel: '81e6d41559978f2cad55bffbafadf727',
    secret: '0d8e5f4f286a891bca2ce1bbe6a06d17fe4ee3beac577506866a57122e7b1850',
  });
  assert.deepEqual(pair, deviceAgreement.pair(b, tablet, ap, phone));
  for (const invalid of [ap, bp.toUpperCase(), '00'.repeat(32), 'ed' + 'ff'.repeat(30) + '7f'])
    assert.throws(() => deviceAgreement.pair(a, phone, invalid, tablet));
});

test('the two sides compare the same code and accept only the intended message type', () => {
  const pair = generateKeyPairSync('x25519');
  const guest = Buffer.from(pair.publicKey.export({ format: 'jwk' }).x, 'base64url');
  const offer = '12'.repeat(16);
  const owner = 'Écran';
  const offerSession = acceptOffer(createHash('sha256').update(guest).digest(), offer, owner);
  const host = offerSession.host;
  const localKeys = offerSession.verify(guest);
  const key = { kty: 'OKP', crv: 'X25519', x: host.toString('base64url') };
  const secret = diffieHellman({
    privateKey: pair.privateKey,
    publicKey: createPublicKey({ key, format: 'jwk' }),
  });
  const phoneKeys = offerKeys(secret, offer, owner, host, guest);
  assert.match(localKeys.code, /^\d{6}$/);
  assert.equal(phoneKeys.code, localKeys.code);
  const frame = phoneKeys.seal('Téléphone', 'name');
  assert.equal(frame.length, frameSize);
  assert.equal(localKeys.open(frame, 'name'), 'Téléphone');
  assert.throws(() => localKeys.open(frame, 'receipt'));
  assert.throws(() => offerSession.verify(randomBytes(32)));
});
