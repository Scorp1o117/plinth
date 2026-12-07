// Test helper: a throw-away key pair and files in the format `tauri build` writes (minisign, as read by verify-updater-sig.mjs).
// Only the tests use it. The real release key is never touched; a test builds its own tauri.conf.json that carries the test public key.
import { createHash, createPrivateKey, generateKeyPairSync, randomBytes, sign } from 'node:crypto';

/** A new Ed25519 key pair with a random 8-byte key id. */
export function makeKeyPair() {
  const { publicKey, privateKey } = generateKeyPairSync('ed25519');
  return { privateKey, raw: publicKey.export({ format: 'der', type: 'spki' }).subarray(-32), keyId: randomBytes(8), privateDerBase64: privateKey.export({ format: 'der', type: 'pkcs8' }).toString('base64') };
}

/** The same key pair again from privateDerBase64 plus its key id (what a fake `tauri build` reads from the environment). */
export function keyPairFrom(privateDerBase64, keyIdHex, rawHex) {
  return { privateKey: createPrivateKey({ key: Buffer.from(privateDerBase64, 'base64'), format: 'der', type: 'pkcs8' }), raw: Buffer.from(rawHex, 'hex'), keyId: Buffer.from(keyIdHex, 'hex') };
}

/** The value of plugins.updater.pubkey in tauri.conf.json: base64 of the minisign public key file. */
export function pubkeyForConf(kp) {
  const text = `untrusted comment: minisign public key: ${kp.keyId.toString('hex').toUpperCase()}\n${Buffer.concat([Buffer.from('Ed'), kp.keyId, kp.raw]).toString('base64')}\n`;
  return Buffer.from(text).toString('base64');
}

/** The content of <setup>.sig: base64 of the minisign signature file, signed over BLAKE2b-512 of the file ('ED'), with a trusted comment. */
export function signBytes(kp, bytes, trustedComment) {
  const sig = sign(null, createHash('blake2b512').update(bytes).digest(), kp.privateKey);
  const global = sign(null, Buffer.concat([sig, Buffer.from(trustedComment)]), kp.privateKey);
  const text = `untrusted comment: signature from tauri secret key\n${Buffer.concat([Buffer.from('ED'), kp.keyId, sig]).toString('base64')}\ntrusted comment: ${trustedComment}\n${global.toString('base64')}\n`;
  return Buffer.from(text).toString('base64');
}

/** The trusted comment `tauri build` writes (this repo reads file: and version: from it). */
export const trustedComment = (file, version) => `timestamp:1700000000\tfile:${file}\tversion:${version}`;

/** A small fake installer; `seed` makes two of them differ. */
export const fakeInstaller = (seed = 'a') => Buffer.concat([Buffer.from(`MZ fake installer ${seed}\n`), Buffer.alloc(4096, seed)]);