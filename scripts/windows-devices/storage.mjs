import { randomBytes, createCipheriv, createDecipheriv } from 'node:crypto';
import { readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { identifier, randomId } from 'pulse-access';

// Pulse Desktop holds an exclusive lock and passes the DPAPI-protected key to
// this process over stdin. DeviceLinks only acknowledges enrollment after save.
let path, key, identity;

export function initialize(root, secret) {
  path = join(root, 'links.bin');
  key = Buffer.from(secret);
  if (key.length !== 32) throw new Error();
}

export function readPrivateRecord(record) {
  if (record !== 'devices') throw new Error();
  let data;
  try {
    data = readFileSync(path);
  } catch (error) {
    if (error.code !== 'ENOENT') throw error;
    identity = randomId();
    return null;
  }
  const cipher = createDecipheriv('aes-256-gcm', key, data.subarray(0, 12));
  cipher.setAuthTag(data.subarray(-16));
  const json = Buffer.concat([cipher.update(data.subarray(12, -16)), cipher.final()]);
  const saved = JSON.parse(json.toString('utf8'));
  if (!saved.links) throw new Error();
  identity = identifier.parse(saved.identity);
  return saved.links;
}

export function ownerId() {
  if (!identity) throw new Error();
  return identity;
}

export function savePrivateRecord(record, links) {
  if (record !== 'devices') throw new Error();
  const nonce = randomBytes(12);
  const cipher = createCipheriv('aes-256-gcm', key, nonce);
  const body = cipher.update(JSON.stringify({ identity: ownerId(), links }));
  const contents = Buffer.concat([nonce, body, cipher.final(), cipher.getAuthTag()]);
  const temp = path + '.' + randomId();
  try {
    writeFileSync(temp, contents, { flag: 'wx', flush: true });
    renameSync(temp, path);
  } finally {
    rmSync(temp, { force: true });
  }
}
