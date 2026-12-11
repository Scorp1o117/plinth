// Signs the exact bytes of latest.json and writes the detached minisign signature latest.json.minisig.
// Usage: node tools/sign-latest-json.mjs <latest.json> [--key <secret file> | --key-env <VAR>] [--out <sig file>]
//        [--pub-out <public key file>] [--legacy]
//
// The signature is over the manifest bytes, not over its JSON meaning: a mirror cannot reformat or edit a byte without
// the signature failing. The trusted comment names latest.json and the manifest version, which the client checks as well
// as the signature. The default form is minisign's pre-hashed one (BLAKE2b-512, `ED`); --legacy signs the raw bytes
// (`Ed`), which the client also accepts for a manifest signed by an older tool.
//
// The secret comes from a key file written by tools/make-update-key.mjs, or from an environment variable holding the
// same base64 seed (for CI). It is never printed, and the tool refuses to overwrite a signature with a different one
// unless --force is given. It also verifies its own output with node:crypto before writing.
// everything this tool prints (and any .txt/.md/.log it writes) goes through scrub(): no user name, workspace path,
// temp folder or LAN address reaches an evidence file (see scrub.mjs; set PLINTH_RAW_LOGS=1 to switch it off)
import './clean-logs.mjs';
import { createHash, createPrivateKey, createPublicKey, sign, verify } from 'node:crypto';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';

const MANIFEST = 'latest.json';
const usage =
  'usage: node tools/sign-latest-json.mjs <latest.json> [--key <secret file> | --key-env <VAR>] [--out <sig>] [--pub-out <pub>] [--legacy] [--force]';

const argv = process.argv.slice(2);
const flag = (name) => {
  const i = argv.indexOf(name);
  if (i < 0) return undefined;
  const v = argv[i + 1];
  if (v === undefined || v.startsWith('--')) {
    console.error(`${name} needs a value\n${usage}`);
    process.exit(2);
  }
  argv.splice(i, 2);
  return v;
};
const takeFlag = (name) => {
  const i = argv.indexOf(name);
  if (i < 0) return false;
  argv.splice(i, 1);
  return true;
};

const keyFile = flag('--key') ?? process.env.PLINTH_UPDATE_SIGN_KEY_FILE;
const keyEnv = flag('--key-env');
const outArg = flag('--out');
const pubOut = flag('--pub-out');
const legacy = takeFlag('--legacy');
const force = takeFlag('--force');
const manifestPath = argv[0];
if (!manifestPath || argv.length > 1) {
  console.error(usage);
  process.exit(2);
}
const out = path.resolve(outArg ?? `${manifestPath}.minisig`);

function fail(message) {
  console.error(message);
  process.exit(1);
}

/** The seed and key id from a key file (`seed:` / `key-id:` lines) or from an environment variable (seed only). */
function readKey() {
  let seedText;
  let keyIdHex;
  if (keyEnv) {
    seedText = process.env[keyEnv];
    keyIdHex = process.env.PLINTH_UPDATE_KEY_ID;
    if (!seedText) fail(`the environment variable ${keyEnv} is empty`);
  } else if (keyFile) {
    if (!existsSync(keyFile)) fail(`the key file ${keyFile} does not exist`);
    const text = readFileSync(keyFile, 'utf8');
    const line = (name) => (text.match(new RegExp(`^${name}:\\s*(\\S+)\\s*$`, 'm')) || [])[1];
    seedText = line('seed');
    keyIdHex = line('key-id') ?? process.env.PLINTH_UPDATE_KEY_ID;
    if (!seedText) fail(`${keyFile} has no seed: line (make it with tools/make-update-key.mjs)`);
  } else {
    fail(`no signing key: give --key <file> or --key-env <VAR> (or set PLINTH_UPDATE_SIGN_KEY_FILE)\n${usage}`);
  }
  const seed = Buffer.from(String(seedText).trim(), 'base64');
  if (seed.length !== 32) fail('the signing seed is not a base64 32-byte Ed25519 seed');
  const priv = createPrivateKey({ key: Buffer.concat([Buffer.from('302e020100300506032b657004220420', 'hex'), seed]), format: 'der', type: 'pkcs8' });
  const pub = createPublicKey(priv).export({ format: 'der', type: 'spki' }).subarray(-32);
  // A key file carries minisign's key id. Without one (an env seed), derive a stable label from the public key.
  const id = keyIdHex ? Buffer.from(keyIdHex.trim(), 'hex') : createHash('sha256').update(pub).digest().subarray(0, 8);
  if (id.length !== 8) fail('the key-id must be 8 bytes (16 hex characters)');
  return { priv, pub, id };
}

const body = readFileSync(manifestPath);
let manifest;
try {
  manifest = JSON.parse(body.toString('utf8'));
} catch (e) {
  fail(`${manifestPath} is not JSON: ${e.message}`);
}
const version = String(manifest.version || '').trim();
if (!version) fail(`${manifestPath} has no version; it is not an update manifest`);
const { priv, pub, id } = readKey();
const keyIdHex = id.toString('hex').toUpperCase();

const hashed = legacy ? body : createHash('blake2b512').update(body).digest();
const signature = sign(null, hashed, priv);
const trustedComment = `timestamp:${Math.floor(Date.now() / 1000)}\tfile:${MANIFEST}\tversion:${version}`;
const globalSignature = sign(null, Buffer.concat([signature, Buffer.from(trustedComment)]), priv);
const algorithm = legacy ? 'Ed' : 'ED';
const binary = Buffer.concat([Buffer.from(algorithm), id, signature]);
const text = [
  `untrusted comment: signature from plinth manifest key ${keyIdHex}`,
  binary.toString('base64'),
  `trusted comment: ${trustedComment}`,
  globalSignature.toString('base64'),
  '',
].join('\n');

// Check the output the same way the client does before anything reaches a file: the file signature, the global signature
// over the trusted comment, and that one flipped byte is rejected.
const spkiKey = createPublicKey({ key: Buffer.concat([Buffer.from('302a300506032b6570032100', 'hex'), pub]), format: 'der', type: 'spki' });
const okFile = verify(null, hashed, spkiKey, signature);
const okComment = verify(null, Buffer.concat([signature, Buffer.from(trustedComment)]), spkiKey, globalSignature);
const flipped = Buffer.from(body);
if (flipped.length) flipped[Math.floor(flipped.length / 2)] ^= 1;
const flippedHash = legacy ? flipped : createHash('blake2b512').update(flipped).digest();
const tamperRejected = !verify(null, flippedHash, spkiKey, signature);
if (!okFile || !okComment || !tamperRejected) fail('the signature this tool produced does not verify; nothing was written');

if (existsSync(out) && !force) {
  const old = readFileSync(out, 'utf8');
  if (old === text) {
    console.log(`${out} already holds this signature for ${version}; kept it`);
    process.exit(0);
  }
  if (old !== text) {
    // Re-signing the same bytes at another second changes the trusted comment. Keeping a signature that is already
    // published is the safe default; --force is for a deliberate re-sign (for example a key rotation).
    const oldTrusted = (old.match(/^trusted comment: (.*)$/m) || [])[1] || '';
    if (oldTrusted.includes(`file:${MANIFEST}`) && oldTrusted.includes(`version:${version}`)) {
      console.log(`${out} already exists for ${version}; kept it (use --force to sign again)`);
      process.exit(0);
    }
    fail(`${out} already exists and is not a signature of this manifest; use --force to replace it`);
  }
}
writeFileSync(out, text, { mode: 0o644 });
if (pubOut) {
  writeFileSync(pubOut, `untrusted comment: minisign public key ${keyIdHex}\n${Buffer.concat([Buffer.from('Ed'), id, pub]).toString('base64')}\n`, { mode: 0o644 });
}
console.log(`signed ${path.basename(manifestPath)} version ${version} (${algorithm === 'ED' ? 'pre-hashed' : 'legacy'} minisign, key ${keyIdHex})`);
console.log(`wrote ${out}`);
if (pubOut) console.log(`wrote ${pubOut}`);
process.exit(0);
