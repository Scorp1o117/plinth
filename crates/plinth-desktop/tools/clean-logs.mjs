// Import this first in a proof script (drive.mjs does it, so every proof that launches the app gets it):
//   import './clean-logs.mjs';
// From then on everything the process prints (console.log, console.error, process.stdout/stderr) and every text file it writes
// with fs.writeFileSync / appendFileSync (.txt .md .log: not data files such as settings.json that a test reads back) goes through scrub() first: no LAN or tailnet
// address, user name or workspace path reaches a log. Pictures are not touched (see scrub.mjs). Set PLINTH_RAW_LOGS=1 to switch it off.
import fs from 'node:fs';
import { syncBuiltinESMExports } from 'node:module';
import { scrub } from './scrub.mjs';

if (!process.env.PLINTH_RAW_LOGS && !globalThis.__plinthCleanLogs) {
  globalThis.__plinthCleanLogs = true;
  const textFile = (p) => typeof p === 'string' && /\.(txt|md|log)$/i.test(p);
  const wrap = (stream) => {
    const w = stream.write.bind(stream);
    stream.write = (chunk, ...rest) => w(typeof chunk === 'string' ? scrub(chunk) : chunk, ...rest);
  };
  wrap(process.stdout);
  wrap(process.stderr);
  for (const name of ['writeFileSync', 'appendFileSync']) {
    const orig = fs[name];
    fs[name] = (file, data, ...rest) => orig(file, textFile(String(file)) && typeof data === 'string' ? scrub(data) : data, ...rest);
  }
  syncBuiltinESMExports();
}
