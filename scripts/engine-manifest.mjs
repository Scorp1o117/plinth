// Signs and verifies the engine manifest (a minisign signature over engine-manifest.json).
//
// The manifest is the list Plinth trusts when api.github.com is unreachable: for every engine version Plinth has
// verified, the SHA-256 and byte size of each file. It is signed with a minisign key; Plinth verifies the signature
// against the public key compiled into it (`crates/plinth-engines/src/engine_manifest.rs`) before it uses one byte of
// it. See docs/engine-manifest.md for the format and the rules (rotation, replay, expiry, downgrade).
//
// Commands
//   node engine-manifest.mjs gen-key --id 8B4C0D1E2F3A4B5C --out test-key
//       Writes <out>.pub (minisign public key file: the form Plinth compares against) and <out>.key (the private key,
//       PKCS8 PEM, never commit a release key).
//   node engine-manifest.mjs sign engine-manifest.json test-key.key --pub test-key.pub [--out <sig>] [--sequence <n>]
//       Writes a standard minisign signature ('ED', prehashed with BLAKE2b-512, plus the trusted comment's own
//       signature). The trusted comment names the file and the document's `sequence`, which Plinth requires; --sequence
//       overrides the number it writes (for the fixture that proves Plinth checks it).
//   node engine-manifest.mjs verify engine-manifest.json --sig engine-manifest.json.minisig --pub test-key.pub
//       Checks a signature the way Plinth does, and reports one flipped byte as rejected.
//
// A key made by `minisign -G` works with `sign` too — pass its `.key` file to `minisign -S` instead; this tool only
// writes the same 4-line `.minisig` shape, so either tool's output verifies the same way in Plinth.
import { createHash, generateKeyPairSync, sign as edSign, verify as edVerify, createPrivateKey, createPublicKey } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';

const SPKI_PREFIX = Buffer.from('302a300506032b6570032100', 'hex'); // Ed25519 SubjectPublicKeyInfo header

function usage(code = 2) {
  console.error('usage: node engine-manifest.mjs gen-key --id <hex> --out <prefix> | sign <manifest.json> <key.key> [--out <sig>] | verify <manifest.json> [--sig <sig>] [--pub <pub>]');
  process.exit(code);
}

/// A raw Ed25519 public key (32 bytes) as a Node KeyObject.
function publicKeyFromRaw(raw) {
  return createPublicKey({ key: Buffer.concat([SPKI_PREFIX, raw]), format: 'der', type: 'spki' });
}

/// The 42-byte minisign public key: `ED` + key id (8 bytes) + the Ed25519 key (32 bytes).
function minisignPublicKey(keyIdHex, raw) {
  const id = Buffer.from(keyIdHex, 'hex');
  if (id.length !== 8) throw new Error('the key id must be 8 bytes of hex (16 characters)');
  return Buffer.concat([Buffer.from('ED'), id, raw]);
}

function genKey(argv) {
  const idAt = argv.indexOf('--id');
  const outAt = argv.indexOf('--out');
  if (idAt < 0 || outAt < 0) usage();
  const keyIdHex = argv[idAt + 1];
  const out = argv[outAt + 1];
  const { privateKey, publicKey } = generateKeyPairSync('ed25519');
  const raw = publicKey.export({ format: 'der', type: 'spki' }).subarray(SPKI_PREFIX.length);
  const pub = minisignPublicKey(keyIdHex, raw);
  writeFileSync(`${out}.pub`, `untrusted comment: minisign public key ${keyIdHex.toUpperCase()}\n${pub.toString('base64')}\n`);
  writeFileSync(`${out}.key`, privateKey.export({ format: 'pem', type: 'pkcs8' }));
  console.log(`key id:  ${keyIdHex.toUpperCase()}`);
  console.log(`public:  ${out}.pub`);
  console.log(`private: ${out}.key  (keep it out of the repository unless it is a test key)`);
}

/// A minisign signature file for `data`: line 1 an untrusted comment, line 2 base64('ED' + key id + signature), line 3
/// the trusted comment, line 4 base64(the signature over line 2's signature and the trusted comment).
function signDoc(data, privateKeyPem, keyId, trustedComment) {
  const privateKey = createPrivateKey(privateKeyPem);
  const digest = createHash('blake2b512').update(data).digest();
  const sig = edSign(null, digest, privateKey);
  const bin1 = Buffer.concat([Buffer.from('ED'), keyId, sig]);
  const globalSig = edSign(null, Buffer.concat([sig, Buffer.from(trustedComment)]), privateKey);
  return `untrusted comment: signature from Plinth engine manifest key\n${bin1.toString('base64')}\ntrusted comment: ${trustedComment}\n${globalSig.toString('base64')}\n`;
}

/// The 42-byte public key of a `.pub` file, whose key id a signature carries.
function readPublicKey(path) {
  const lines = readFileSync(path, 'utf8').trim().split(/\r?\n/);
  const pub = Buffer.from(lines[1], 'base64'); // ED + key id (8) + key (32)
  if (pub.length !== 42) throw new Error(`${path} is not a minisign public key file`);
  return pub;
}

function sign(argv) {
  const docPath = argv[0];
  const keyPath = argv[1];
  if (!docPath || !keyPath) usage();
  const opt = (name) => {
    const i = argv.indexOf(name);
    return i >= 0 ? argv[i + 1] : undefined;
  };
  const pubPath = opt('--pub');
  if (!pubPath) {
    console.error('sign needs --pub <prefix>.pub: the key id of a minisign signature is not in the PEM key');
    process.exit(2);
  }
  const pub = readPublicKey(pubPath);
  const data = readFileSync(docPath);
  // The trusted comment names the document and its sequence, the way the app's channel names latest.json and its
  // version: Plinth requires both, so a signature cannot be paired with a document that only happens to parse.
  let sequence = opt('--sequence');
  if (sequence === undefined) {
    try {
      sequence = String(JSON.parse(data.toString('utf8')).sequence);
    } catch (e) {
      console.error(`sign: ${docPath} is not a JSON document with a sequence (${e.message})`);
      process.exit(2);
    }
  }
  const text = signDoc(data, readFileSync(keyPath, 'utf8'), pub.subarray(2, 10), `file:engine-manifest.json sequence:${sequence}`);
  const out = opt('--out') || `${docPath}.minisig`;
  writeFileSync(out, text);
  console.log(`${out}`);
}

function verify(argv) {
  const docPath = argv[0];
  if (!docPath) usage();
  const opt = (name, fallback) => {
    const i = argv.indexOf(name);
    return i >= 0 ? argv[i + 1] : fallback;
  };
  const sigPath = opt('--sig', `${docPath}.minisig`);
  const pubPath = opt('--pub', 'engine-manifest.pub');
  const pub = readPublicKey(pubPath);
  const sigLines = readFileSync(sigPath, 'utf8').trim().split(/\r?\n/);
  const bin1 = Buffer.from(sigLines[1], 'base64'); // ED + key id (8) + signature (64)
  const trusted = sigLines[2].replace(/^trusted comment: /, '');
  const globalSig = Buffer.from(sigLines[3], 'base64');
  const key = publicKeyFromRaw(pub.subarray(10, 42));
  const sameId = pub.subarray(2, 10).equals(bin1.subarray(2, 10));
  const data = readFileSync(docPath);
  const sigOk = sameId && edVerify(null, createHash('blake2b512').update(data).digest(), key, bin1.subarray(10, 74));
  const commentOk = edVerify(null, Buffer.concat([bin1.subarray(10, 74), Buffer.from(trusted)]), key, globalSig);
  const tampered = Buffer.from(data);
  tampered[Math.floor(tampered.length / 2)] ^= 1;
  const tamperedOk = edVerify(null, createHash('blake2b512').update(tampered).digest(), key, bin1.subarray(10, 74));
  console.log(`key id:                            ${pub.subarray(2, 10).toString('hex').toUpperCase()}`);
  console.log(`file signature verifies:           ${sigOk}`);
  console.log(`trusted comment verifies:          ${commentOk}`);
  console.log(`one flipped byte is rejected:      ${!tamperedOk}`);
  process.exit(sigOk && commentOk && !tamperedOk ? 0 : 1);
}

const [cmd, ...rest] = process.argv.slice(2);
if (cmd === 'gen-key') genKey(rest);
else if (cmd === 'sign') sign(rest);
else if (cmd === 'verify') verify(rest);
else usage();
