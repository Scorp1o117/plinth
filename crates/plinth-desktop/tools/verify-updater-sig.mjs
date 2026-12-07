// Verifies a Tauri updater signature (minisign, as written by `tauri build`) against the public key committed in tauri.conf.json.
// Usage: node tools/verify-updater-sig.mjs <installer.exe> [<installer.exe.sig>] [--conf <tauri.conf.json>]
// --conf names another config to read the public key from (the tests use it with a key pair they generate); the default is ../tauri.conf.json.
// Prints the key id, the file name and version from the trusted comment, and whether the signature and the trusted comment verify.
// Also flips one byte in memory and checks that verification then fails.
// everything this tool prints (and any .txt/.md/.log it writes) goes through scrub(): no user name, workspace path, temp folder or LAN address reaches an evidence file
// (see scrub.mjs; set PLINTH_RAW_LOGS=1 to switch it off)
import './clean-logs.mjs';
import { createHash, createPublicKey, verify } from 'node:crypto';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const argv = process.argv.slice(2);
const ci = argv.indexOf('--conf');
const confPath = ci >= 0 ? path.resolve(argv.splice(ci, 2)[1] || '') : path.join(here, '../tauri.conf.json');
const file = argv[0];
if (!file) { console.error('usage: node tools/verify-updater-sig.mjs <installer.exe> [<sig>] [--conf <tauri.conf.json>]'); process.exit(2); }
const sigFile = argv[1] || `${file}.sig`;
const conf = JSON.parse(readFileSync(confPath, 'utf8'));
const pubText = Buffer.from(conf.plugins.updater.pubkey, 'base64').toString('utf8').split(/\r?\n/);
const pub = Buffer.from(pubText[1], 'base64'); // 'Ed' + key id (8) + key (32)
const sigLines = Buffer.from(readFileSync(sigFile, 'utf8').trim(), 'base64').toString('utf8').split(/\r?\n/);
const sig = Buffer.from(sigLines[1], 'base64'); // 'ED' + key id (8) + signature (64)
const trusted = sigLines[2].replace(/^trusted comment: /, '');
const globalSig = Buffer.from(sigLines[3], 'base64');
const algo = pub.subarray(0, 2).toString(), salgo = sig.subarray(0, 2).toString();
const keyId = pub.subarray(2, 10), sigKeyId = sig.subarray(2, 10);
const spki = (raw) => createPublicKey({ key: Buffer.concat([Buffer.from('302a300506032b6570032100', 'hex'), raw]), format: 'der', type: 'spki' });
const key = spki(pub.subarray(10, 42));
const check = (bytes) => {
  const msg = salgo === 'ED' ? createHash('blake2b512').update(bytes).digest() : bytes; // 'ED' signs the BLAKE2b-512 hash
  return verify(null, msg, key, sig.subarray(10, 74));
};
const data = readFileSync(file);
const ok = algo === 'Ed' && (salgo === 'ED' || salgo === 'Ed') && keyId.equals(sigKeyId) && check(data);
const commentOk = verify(null, Buffer.concat([sig.subarray(10, 74), Buffer.from(trusted)]), key, globalSig);
const tampered = Buffer.from(data); tampered[Math.floor(tampered.length / 2)] ^= 1;
console.log(`public key id (tauri.conf.json): ${keyId.toString('hex').toUpperCase()}`);
console.log(`signature key id:                ${sigKeyId.toString('hex').toUpperCase()}`);
console.log(`trusted comment: ${trusted}`);
console.log(`file signature verifies:          ${ok}`);
console.log(`trusted comment signature verifies: ${commentOk}`);
console.log(`one flipped byte is rejected:     ${!check(tampered)}`);
process.exit(ok && commentOk && !check(tampered) ? 0 : 1);
