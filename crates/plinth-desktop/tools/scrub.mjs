// Keeps private details out of proof logs: LAN and tailnet addresses, user names and workspace paths become placeholders.
//
//   import { scrub } from './scrub.mjs'          scrub(text) -> text with
//       192.168.1.20, 10.1.2.3, 172.16-31.x.x, 100.64-127.x.x (tailnet)  ->  192.168.x.x, 10.x.x.x, 172.x.x.x, 100.x.x.x
//       fe80:: and fd..: addresses (link-local, unique-local, tailnet IPv6)  ->  fdxx::
//       C:\Users\<name>\AppData\Local\Temp\...  ->  <temp>\...
//       C:\Users\<name>\...                     ->  C:\Users\<user>\...
//       D:\Workspace\plinth\...                 ->  <work>\...           (the placeholders the committed RC3 logs use)
//       D:\Workspace\...                        ->  <workspace>\...
//       any other D:\...                        ->  <D>\...
//       this PC's name                          ->  <host>
//   node tools/scrub.mjs --write <file...>     scrub files in place (text files only)
//   node tools/scrub.mjs --check <file...>     list lines that still hold something private, exit 1 if there are any
//   node tools/check-evidence.mjs              --check over every tracked evidence, docs and log file of the repository
//   node tools/scrub.mjs --selftest            run the built-in cases
// `clean-logs.mjs` applies scrub() to everything a proof prints and to the text files it writes, so a normal run writes clean logs.
// Pictures cannot be scrubbed: do not commit a screenshot of a screen that shows an address or a path (Settings, remote access).
import { readFileSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import { fileURLToPath } from 'node:url';

const SEP = String.raw`(?:\\\\|\\|\/)`; // \\ (JSON-escaped), \ or /
const NOT_IN_NUMBER = String.raw`(?<![\d.])`;
const OCT = String.raw`\d{1,3}`;
const AFTER = String.raw`(?!\d|\.\d)`;
const IPV4 = [
  [new RegExp(`${NOT_IN_NUMBER}192\\.168\\.${OCT}\\.${OCT}${AFTER}`, 'g'), '192.168.x.x'],
  [new RegExp(`${NOT_IN_NUMBER}10\\.${OCT}\\.${OCT}\\.${OCT}${AFTER}`, 'g'), '10.x.x.x'],
  [new RegExp(`${NOT_IN_NUMBER}172\\.(?:1[6-9]|2\\d|3[01])\\.${OCT}\\.${OCT}${AFTER}`, 'g'), '172.x.x.x'],
  [new RegExp(`${NOT_IN_NUMBER}100\\.(?:6[4-9]|[7-9]\\d|1[01]\\d|12[0-7])\\.${OCT}\\.${OCT}${AFTER}`, 'g'), '100.x.x.x'],
];
const IPV6 = /(?<![\w:])(?:fe80|fd[0-9a-f]{2})(?::[0-9a-f]{0,4}){2,7}(?:%\w+)?(?![\w:])/gi;
const TEMP = new RegExp(`[A-Za-z]:${SEP}Users${SEP}(?:<user>|[^\\\\/"'\\s<>|:*?]+)${SEP}AppData${SEP}Local${SEP}Temp(?![\\w-])`, 'gi');
const USERS = new RegExp(`([A-Za-z]:)(${SEP})Users(${SEP})([^\\\\/"'\\s<>|:*?]+)`, 'gi');
const WORK = new RegExp(`(?<![A-Za-z0-9])D:${SEP}Workspace${SEP}plinth(?![\\w-])`, 'gi');
const WORKSPACE = new RegExp(`(?<![A-Za-z0-9])D:${SEP}Workspace(?![\\w-])`, 'gi');
const DRIVE_D = new RegExp(`(?<![A-Za-z0-9])D:(?=${SEP})`, 'gi');

const host = os.hostname();
const hostRe = host && host.length >= 3 ? new RegExp(`(?<![\\w-])${host.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}(?![\\w-])`, 'gi') : null;

export function scrub(text) {
  let s = String(text);
  for (const [re, to] of IPV4) s = s.replace(re, to);
  s = s.replace(IPV6, 'fdxx::');
  s = s.replace(TEMP, '<temp>');
  // the user's own folder name; the folders Windows itself has stay
  s = s.replace(USERS, (m, drive, a, b, name) => (/^(Public|Default|Default User|All Users)$/i.test(name) ? m : `${drive}${a}Users${b}<user>`));
  s = s.replace(WORK, '<work>').replace(WORKSPACE, '<workspace>').replace(DRIVE_D, '<D>');
  if (hostRe) s = s.replace(hostRe, '<host>');
  return s;
}

// `D:\Plinth` is the library folder the help text and the docs use as their example, not a folder of this PC: `leaks` lets it stand.
const EXAMPLE = new RegExp(`(?<![A-Za-z0-9])D:${SEP}Plinth(?![\\w-])`, 'gi');

/** Lines that still hold something private (for --check). The documented example folder `D:\Plinth` is not counted. */
export function leaks(text) {
  return String(text)
    .split(/\r?\n/)
    .map((l, i) => [i + 1, l.replace(EXAMPLE, '<example>')])
    .filter(([, l]) => scrub(l) !== l);
}

function selfTest() {
  const cases = [
    ['http://192.168.1.20:17870/v1', 'http://192.168.x.x:17870/v1'],
    ['10.0.0.5 and 10.20.30.40', '10.x.x.x and 10.x.x.x'],
    ['172.16.0.9 172.31.255.1 172.32.0.1 172.15.0.1', '172.x.x.x 172.x.x.x 172.32.0.1 172.15.0.1'],
    ['100.64.1.2 100.127.0.1 100.128.0.1 100.63.0.1', '100.x.x.x 100.x.x.x 100.128.0.1 100.63.0.1'],
    ['SDK 10.0.28000.0 and rustc 1.100.1 and 127.0.0.1:17870 and 0.0.0.0', 'SDK 10.0.28000.0 and rustc 1.100.1 and 127.0.0.1:17870 and 0.0.0.0'],
    ['fe80::1a2b:3c4d:5e6f:7a8b%12 fd7a:115c:a1e0::1', 'fdxx:: fdxx::'],
    [String.raw`C:\Users\someone\AppData\Roaming\Plinth`, String.raw`C:\Users\<user>\AppData\Roaming\Plinth`],
    ['c:/users/Someone/x', 'c:/Users/<user>/x'],
    [String.raw`"C:\\Users\\bob\\x"`, String.raw`"C:\\Users\\<user>\\x"`],
    [String.raw`C:\Users\Public\x`, String.raw`C:\Users\Public\x`],
    [String.raw`wrote C:\Users\someone\AppData\Local\Temp\latest-check.json`, String.raw`wrote <temp>\latest-check.json`],
    [String.raw`C:\Users\<user>\AppData\Local\Temp\x and "C:\\Users\\bob\\AppData\\Local\\Temp\\y"`, String.raw`<temp>\x and "<temp>\\y"`],
    [String.raw`C:\Users\someone\AppData\Local\Plinth\plinth.exe`, String.raw`C:\Users\<user>\AppData\Local\Plinth\plinth.exe`],
    [String.raw`D:\Workspace\plinth\tmp\install-rc3`, String.raw`<work>\tmp\install-rc3`],
    ['D:/Workspace/plinth/tmp/a', '<work>/tmp/a'],
    [String.raw`"D:\\Workspace\\plinth\\models"`, String.raw`"<work>\\models"`],
    [String.raw`D:\Workspace\design-director\package.json`, String.raw`<workspace>\design-director\package.json`],
    [String.raw`D:\Plinth\models and d:/x`, String.raw`<D>\Plinth\models and <D>/x`],
    [String.raw`"mount": "D:\\"`, String.raw`"mount": "<D>\\"`],
    [String.raw`C:\Windows\System32 and ID:\n`, String.raw`C:\Windows\System32 and ID:\n`],
  ];
  let bad = 0;
  for (const [i, want] of cases) { const got = scrub(i); if (got !== want) { bad++; console.log(`FAIL ${i}\n  got  ${got}\n  want ${want}`); } }
  if (host.length >= 3) { const got = scrub(`on ${host} now`); if (got !== 'on <host> now') { bad++; console.log(`FAIL host: ${got}`); } }
  // `leaks` lets the example folder stand and nothing else
  const leakCases = [
    [String.raw`plinth run D:\Plinth\models\x.gguf --library D:\Plinth`, 0],
    [String.raw`D:\Plinthy\x`, 1],
    [String.raw`D:\models\a.gguf`, 1],
    [String.raw`C:\Users\someone\x`, 1],
    ['http://192.168.1.2:1', 1],
    ['http://100.64.0.9:1', 1],
    [String.raw`D:\Workspace\plinth\x`, 1],
  ];
  for (const [i, n] of leakCases) {
    const got = leaks(i).length;
    if (got !== n) { bad++; console.log(`FAIL leaks(${i}): ${got}, want ${n}`); }
  }
  console.log(bad ? `${bad} failed` : `scrub: ${cases.length + 1 + leakCases.length} cases ok`);
  return bad ? 1 : 0;
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  const [mode, ...files] = process.argv.slice(2);
  if (mode === '--selftest') process.exit(selfTest());
  if (mode === '--write') { for (const f of files) { const t = readFileSync(f, 'utf8'); const c = scrub(t); if (c !== t) { writeFileSync(f, c); console.log(`scrubbed ${f}`); } } }
  else if (mode === '--check') {
    let n = 0;
    for (const f of files) for (const [no, l] of leaks(readFileSync(f, 'utf8'))) { n++; console.log(`${f}:${no}: ${l.slice(0, 160)}`); }
    console.log(n ? `${n} line(s) still hold a private detail` : `scrub check: ${files.length} file(s) clean`);
    process.exit(n ? 1 : 0);
  } else { console.error('usage: node tools/scrub.mjs --write|--check <file...> | --selftest'); process.exit(2); }
}
