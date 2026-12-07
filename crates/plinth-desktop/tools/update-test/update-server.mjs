// Static update server for the local update test. Serves <root>/<path>; logs every request to <root>/requests.log.
// node update-server.mjs <root> [port]
import http from 'node:http';
import { readFileSync, existsSync, appendFileSync, statSync } from 'node:fs';
import path from 'node:path';

const root = path.resolve(process.argv[2] || '.');
const port = Number(process.argv[3] || 8123);
http.createServer((req, res) => {
  const p = decodeURIComponent(new URL(req.url, 'http://x').pathname);
  appendFileSync(path.join(root, 'requests.log'), `${new Date().toISOString()} ${req.method} ${p}\n`);
  const f = path.normalize(path.join(root, p));
  if (!f.startsWith(root) || !existsSync(f) || !statSync(f).isFile()) { res.writeHead(404); return res.end('not found'); }
  const body = readFileSync(f);
  res.writeHead(200, { 'Content-Type': f.endsWith('.json') ? 'application/json' : 'application/octet-stream', 'Content-Length': body.length });
  res.end(body);
}).listen(port, '127.0.0.1', () => console.log(`update server on http://127.0.0.1:${port}/ (root ${root})`));
