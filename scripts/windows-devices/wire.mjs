// Compatibility with NearbyOffers.swift and OfferWire.kt. Use the platform's
// X25519, HKDF and authenticated AES-GCM implementations for these fixed frames.
import {
  createCipheriv,
  createDecipheriv,
  createHash,
  createPrivateKey,
  createPublicKey,
  diffieHellman,
  generateKeyPairSync,
  hkdfSync,
  randomBytes,
  timingSafeEqual,
} from 'node:crypto';

const hex32 = /^[a-f0-9]{64}$/;
const hex16 = /^[a-f0-9]{32}$/;
const utf8 = new TextDecoder('utf8', { fatal: true });
const rawPublic = (key) => Buffer.from(key.export({ format: 'jwk' }).x, 'base64url');
function privateKey(seed) {
  if (!hex32.test(seed) || /^0+$/.test(seed)) throw new Error();
  // RFC 8410 PKCS#8 wrapper for a raw 32-byte X25519 secret.
  const key = Buffer.from('302e020100300506032b656e04220420' + seed, 'hex');
  return createPrivateKey({ key, format: 'der', type: 'pkcs8' });
}
function shared(local, remote) {
  const key = { kty: 'OKP', crv: 'X25519', x: remote.toString('base64url') };
  return diffieHellman({ privateKey: local, publicKey: createPublicKey({ key, format: 'jwk' }) });
}
function derive(secret, context, label, size = 32) {
  return Buffer.from(hkdfSync('sha256', secret, context, label, size));
}

export const deviceAgreement = {
  publicKey(seed) {
    return rawPublic(createPublicKey(privateKey(seed))).toString('hex');
  },
  pair(seed, localId, remotePublic, remoteId) {
    if (
      !hex16.test(localId) ||
      !hex16.test(remoteId) ||
      localId === remoteId ||
      !hex32.test(remotePublic)
    )
      throw new Error();
    const mine = this.publicKey(seed);
    const remote = Buffer.from(remotePublic, 'hex');
    // Reject noncanonical public encodings, as the mobile clients do.
    if (
      mine === remotePublic ||
      Buffer.compare(
        Buffer.from(remote).reverse(),
        Buffer.from('7f' + 'ff'.repeat(30) + 'ed', 'hex'),
      ) >= 0
    )
      throw new Error();
    const secret = shared(privateKey(seed), remote);
    const context = [localId + mine, remoteId + remotePublic].sort().join('');
    return {
      channel: derive(secret, context, 'pulse-introduction/v1/channel', 16).toString('hex'),
      secret: derive(secret, context, 'pulse-introduction/v1/psk').toString('hex'),
    };
  },
};

export const frameSize = 209;
export function offerKeys(secret, offer, owner, host, guest) {
  const context = Buffer.concat([
    Buffer.from('pulse-device/v1/' + offer),
    host,
    guest,
    Buffer.from(owner),
  ]);
  const key = derive(secret, context, 'encryption');
  const number = derive(secret, context, 'comparison').readUInt32BE();
  return {
    code: (number % 1_000_000).toString().padStart(6, '0'),
    seal(text, purpose) {
      const bytes = Buffer.from(text);
      if (bytes.length > 180) throw new Error();
      const padded = Buffer.alloc(181);
      padded[0] = bytes.length;
      bytes.copy(padded, 1);
      const nonce = randomBytes(12);
      const cipher = createCipheriv('aes-256-gcm', key, nonce);
      cipher.setAAD(Buffer.from(purpose));
      return Buffer.concat([nonce, cipher.update(padded), cipher.final(), cipher.getAuthTag()]);
    },
    open(frame, purpose) {
      if (frame.length !== frameSize) throw new Error();
      const cipher = createDecipheriv('aes-256-gcm', key, frame.subarray(0, 12));
      cipher.setAAD(Buffer.from(purpose));
      cipher.setAuthTag(frame.subarray(-16));
      const padded = Buffer.concat([cipher.update(frame.subarray(12, -16)), cipher.final()]);
      if (padded[0] > 180) throw new Error();
      return utf8.decode(padded.subarray(1, padded[0] + 1));
    },
  };
}

// A fresh key per connection, disclosed only after the guest commits to its key.
export function acceptOffer(commitment, offer, owner) {
  const pair = generateKeyPairSync('x25519');
  const host = rawPublic(pair.publicKey);
  return {
    host,
    verify(guest) {
      const digest = createHash('sha256').update(guest).digest();
      if (!timingSafeEqual(commitment, digest)) throw new Error();
      return offerKeys(shared(pair.privateKey, guest), offer, owner, host, guest);
    },
  };
}
