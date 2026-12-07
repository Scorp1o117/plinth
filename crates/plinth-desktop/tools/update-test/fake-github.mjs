// A fake GitHub for the feedback tests: the OAuth device flow, GET /user and PUT /user/starred/<repo>.
// Nothing here talks to the real GitHub. Every request is appended to <log> (tokens are cut to 4 characters).
// node fake-github.mjs <log> [port] [approve-after-polls]
import http from 'node:http';
import { appendFileSync } from 'node:fs';

const log = process.argv[2] || 'fake-github.log';
const port = Number(process.argv[3] || 8124);
const approveAfter = Number(process.argv[4] || 2);
let polls = 0;
const note = (s) => appendFileSync(log, `${new Date().toISOString()} ${s}\n`);
const send = (res, code, obj) => { const b = JSON.stringify(obj); res.writeHead(code, { 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(b) }); res.end(b); };

http.createServer((req, res) => {
  let body = '';
  req.on('data', (c) => (body += c));
  req.on('end', () => {
    const u = new URL(req.url, 'http://x');
    const auth = (req.headers.authorization || '').replace(/^Bearer /, '');
    note(`${req.method} ${u.pathname} ${body ? 'body=' + body.replace(/device_code=[^&]+/, 'device_code=<cut>') : ''} ${auth ? 'token=' + auth.slice(0, 4) + '…' : ''}`.trim());
    if (u.pathname === '/login/device/code') return send(res, 200, { device_code: 'DEV-CODE-123456', user_code: 'WDJB-MJHT', verification_uri: `http://127.0.0.1:${port}/login/device`, expires_in: 900, interval: 1 });
    if (u.pathname === '/login/oauth/access_token') {
      polls++;
      if (polls <= approveAfter) return send(res, 200, { error: 'authorization_pending' });
      return send(res, 200, { access_token: 'gho_FAKE_TEST_TOKEN_0000', token_type: 'bearer', scope: 'public_repo' });
    }
    if (u.pathname === '/user') return send(res, auth ? 200 : 401, auth ? { login: 'test-user' } : { message: 'Requires authentication' });
    if (u.pathname.startsWith('/user/starred/') && req.method === 'PUT') { res.writeHead(auth ? 204 : 401); return res.end(); }
    if (u.pathname === '/login/device') { res.writeHead(200, { 'Content-Type': 'text/html' }); return res.end('<h1>fake device page</h1>'); }
    send(res, 404, { message: 'not found' });
  });
}).listen(port, '127.0.0.1', () => console.log(`fake github on http://127.0.0.1:${port}/`));
