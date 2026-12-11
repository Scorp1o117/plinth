// Creates the key pair that signs `latest.json` (the detached latest.json.minisig), never the installer.
// Usage: node tools/make-update-key.mjs [--out <update-manifest.key>] [--pub-out <update-manifest.key.pub>] [--force]
//
// The secret file holds the raw 32-byte Ed25519 seed and the 8-byte minisign key id. It is written with the owner's
// permissions where the platform has them, and the seed is never printed: this tool's output can go into a log.
// The public file is a normal minisign public key file; it is the value for PLINTH_UPDATE_MANIFEST_KEYS (either its
// second line, or the whole file: build.rs accepts both). tools/sign-latest-json.mjs reads the secret file or the same
// seed from an environment variable in CI.
//
// This key is separate from the Tauri updater key in tauri.conf.json: that one signs the Windows installer, this one
// signs the metadata. Rotating it does not invalidate a single published installer.
// everything this tool prints (and any .txt/.md/.log it writes) goes through scrub(): no user name, workspace path,
// temp folder or LAN address reaches an evidence file (see scrub.mjs; set PLINTH_RAW_LOGS=1 to switch it off)
import './clean-logs.mjs';
import { generateKeyPairSync, randomBytes } from 'node:crypto';
import { existsSync, mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';

const argv = process.argv.slice(2);
const flagValue = (name, fallback) => {
  const i = argv.indexOf(name);
  if (i < 0) return fallback;
  const v = argv[i + 1];
  if (v === undefined || v.startsWith('--')) {
    console.error(`${name} needs a value`);
    process.exit(2);
  }
  argv.splice(i, 2);
  return v;
};
const force = argv.includes('--force');
if (argv.includes('--force')) argv.splice(argv.indexOf('--force'), 1);
const out = path.resolve(flagValue('--out', 'update-manifest.key'));
const pubOut = path.resolve(flagValue('--pub-out', `${out}.pub`));
if (argv.length) {
  console.error(`unknown arguments: ${argv.join(' ')}\nusage: node tools/make-update-key.mjs [--out <key>] [--pub-out <pub>] [--force]`);
  process.exit(2);
}
for (const p of [out, pubOut]) {
  if (existsSync(p) && !force) {
    console.error(`${p} already exists; refusing to replace a signing key (use --force only if you are sure)`);
    process.exit(1);
  }
}
const { publicKey, privateKey } = generateKeyPairSync('ed25519');
// Ed25519 PKCS#8 is a 16-byte header followed by the seed; SPKI is a 12-byte header followed by the public key.
const seed = privateKey.export({ format: 'der', type: 'pkcs8' }).subarray(-32);
const pub = publicKey.export({ format: 'der', type: 'spki' }).subarray(-32);
// minisign's key id is an arbitrary 8-byte label that ties a signature to a key. Random is what minisign does.
const keyId = randomBytes(8);
const keyIdHex = keyId.toString('hex').toUpperCase();
const keyText = [
  '# Plinth update manifest signing key (Ed25519 seed). KEEP THIS FILE SECRET.',
  '# It signs latest.json; it does not sign the Windows installer (that key lives in tauri.conf.json).',
  `key-id: ${keyIdHex}`,
  `seed: ${seed.toString('base64')}`,
  '',
].join('\n');
const pubBytes = Buffer.concat([Buffer.from('Ed'), keyId, pub]);
const pubText = `untrusted comment: minisign public key ${keyIdHex}\n${pubBytes.toString('base64')}\n`;
for (const d of [path.dirname(out), path.dirname(pubOut)]) mkdirSync(d, { recursive: true });
writeFileSync(out, keyText, { mode: 0o600 });
writeFileSync(pubOut, pubText, { mode: 0o644 });
// Only paths and the public id: never the seed, never the private key.
console.log(`wrote ${out} (secret, keep it out of git and out of logs)`);
console.log(`wrote ${pubOut} (public key id ${keyIdHex})`);
console.log('put the second line of the public file into PLINTH_UPDATE_MANIFEST_KEYS, or pass the whole file to build.rs');
process.exit(0);
