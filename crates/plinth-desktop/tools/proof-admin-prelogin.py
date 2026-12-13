"""Real Edge proof for the /admin page before it has signed in, with everything a browser requests observed.

Run with Python Playwright and the path to cargo's admin_web test executable:

    python crates/plinth-desktop/tools/proof-admin-prelogin.py <admin_web test exe> [evidence dir]

The fixture is a real gateway on an ephemeral loopback listener, with synthetic keys and a fake program. A small
loopback HTTP relay sits in front of it only so every request is visible, including the browser's own
`/favicon.ico` (a page's response events never show that one). The page is opened four times without a sign-in;
after the first tab signs in, the others must catch up through the shared cookie, and a logout followed by a
second sign-in in another tab must leave every tab working. A second, fresh fixture then checks that wrong keys
still hit the gateway's own limits. No user key, cookie or token is printed: the timeline holds the phase, the
time, the method, the path and the status of each request. Nothing here is asserted until the run is over, so a
broken page still prints the whole picture.
"""
import collections
import http.client
import re
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.error import HTTPError
from urllib.parse import urlparse
from urllib.request import Request, urlopen

from playwright.sync_api import sync_playwright

# The fixture's own synthetic constant, read from the test file so the two cannot drift apart.
HERE = Path(__file__).resolve()
MKEY = re.search(r'const MKEY: &str = "([^"]+)"', (HERE.parents[2] / 'plinth-engines/tests/admin_web.rs').read_text(encoding='utf-8')).group(1)
ARGS = [a for a in sys.argv[1:] if not a.startswith('--')]
QUICK = '--quick' in sys.argv  # the pre-fix run: stop after the first sign-in's own reads
OUT = Path(ARGS[1]).resolve() if len(ARGS) > 1 else Path('target/admin-prelogin-evidence').resolve()
OUT.mkdir(exist_ok=True, parents=True)
ICONS = {'/favicon.ico', '/favicon.png', '/apple-touch-icon.png', '/apple-touch-icon-precomposed.png'}


class Requests:
    """What the relay saw, tagged with the phase the page was in when it arrived."""

    def __init__(self):
        self.lock = threading.Lock()
        self.entries = []
        self.phase = ['start']

    def add(self, method, path, status):
        with self.lock:
            self.entries.append((self.phase[0], round(time.monotonic(), 3), method, path, status))

    def set_phase(self, name):
        with self.lock:
            self.phase[0] = name

    def between(self, *names):
        with self.lock:
            return [e for e in self.entries if e[0] in names]


class Relay(BaseHTTPRequestHandler):
    """One request to the fixture, with Host and Origin rewritten to the fixture's own address (the gateway refuses a
    login whose Origin is not its Host, and the browser's Origin names this relay)."""

    protocol_version = 'HTTP/1.1'

    def do_GET(self):
        self.relay()

    def do_HEAD(self):
        self.relay()

    def do_POST(self):
        self.relay()

    def relay(self):
        length = self.headers.get('Content-Length')
        body = self.rfile.read(int(length)) if length else None
        hop = {'connection', 'keep-alive', 'proxy-connection', 'te', 'trailer', 'upgrade', 'transfer-encoding', 'host', 'origin', 'accept-encoding'}
        headers = {k: v for k, v in self.headers.items() if k.lower() not in hop}
        headers['Host'] = self.server.target_netloc
        if self.headers.get('Origin'):
            headers['Origin'] = self.server.target_origin
        try:
            conn = http.client.HTTPConnection(self.server.target_host, self.server.target_port, timeout=15)
            conn.request(self.command, self.path, body=body, headers=headers)
            answer = conn.getresponse()
            data = answer.read()
            status = answer.status
            given = answer.getheaders()
            conn.close()
        except Exception as e:  # a broken relay must say so, not fail the page silently
            data, status, given = str(e).encode(), 502, [('Content-Type', 'text/plain')]
        self.send_response(status)
        for k, v in given:
            if k.lower() in {'connection', 'keep-alive', 'transfer-encoding', 'content-length'}:
                continue
            self.send_header(k, v)
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        if self.command != 'HEAD':
            self.wfile.write(data)
        self.server.requests.add(self.command, self.path, status)

    def log_message(self, *args):
        pass


def fixture(exe):
    """Start the browser fixture test and wait for its address."""
    proc = subprocess.Popen([exe, '--ignored', '--exact', 'browser_fixture', '--nocapture'], stdout=subprocess.PIPE, text=True)
    deadline = time.monotonic() + 30
    for line in proc.stdout:
        if 'ADMIN_FIXTURE=' in line:
            return proc, line.split('=', 1)[1].strip()
        if time.monotonic() > deadline:
            break
    proc.terminate()
    raise RuntimeError('the fixture printed no ADMIN_FIXTURE address')


def stop(proc):
    proc.terminate()
    proc.wait()


def relay_to(target):
    netloc = urlparse(target).netloc
    server = ThreadingHTTPServer(('127.0.0.1', 0), Relay)
    server.daemon_threads = True
    server.target_netloc = netloc
    server.target_host, server.target_port = netloc.split(':')[0], int(netloc.split(':')[1])
    server.target_origin = f'http://{netloc}'
    server.requests = Requests()
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server, f'http://127.0.0.1:{server.server_address[1]}'


def visible(page, selector):
    try:
        return page.is_visible(selector)
    except Exception:
        return False


def wait_for(page, predicate, timeout=8000):
    """Poll the page from the outside; a page that never gets there is a result, not a crash."""
    end = time.monotonic() + timeout / 1000
    while time.monotonic() < end:
        try:
            if predicate():
                return True
        except Exception:
            pass
        page.wait_for_timeout(250)
    return False


def status_loaded(page):
    return page.evaluate("document.querySelector('#f-version').textContent.trim() !== '—'") is True


def login(page):
    """Fill the form with the fixture's synthetic key and report the login answer's status."""
    page.fill('#logininput', MKEY)
    with page.expect_response(lambda r: urlparse(r.url).path == '/plinth/v1/admin/login' and r.request.method == 'POST') as sent:
        page.click('#loginform button[type=submit]')
    return sent.value.status


def what_the_tab_shows(page):
    try:
        if visible(page, '#logininput'):
            return 'sign-in form'
        return 'dashboard' if status_loaded(page) else 'waiting for status'
    except Exception:
        return 'gone'


def direct(base, path, key=None, method='GET', body=None):
    """One request straight to the fixture (no relay), for the wrong-key checks."""
    headers = {'Content-Type': 'application/json'}
    if key:
        headers['Authorization'] = f'Bearer {key}'
    if method == 'POST':
        headers['Origin'] = base
        body = b'{}' if body is None else body
    req = Request(base + path, data=body, headers=headers, method=method)
    try:
        with urlopen(req, timeout=10) as r:
            return r.status, r.headers.get('Retry-After'), r.read().decode('utf-8', 'replace')[:120]
    except HTTPError as e:
        return e.code, e.headers.get('Retry-After'), e.read().decode('utf-8', 'replace')[:120]


def wrong_keys_still_limited(exe):
    """A fresh fixture: ten wrong keys limit the address, the right key is refused while it is limited, and five wrong
    management keys lock the login for its own five minutes."""
    proc, base = fixture(exe)
    lines, out = [], []
    try:
        for i in range(10):
            status, _, _ = direct(base, '/plinth/v1/status', key=f'wrong-key-number-{i:08}')
            out.append(status)
            lines.append(f'wrong key {i + 1}: {status}')
        status, retry, _ = direct(base, '/plinth/v1/status', key='wrong-key-number-final')
        out.append(status)
        lines.append(f'eleventh wrong key: {status}' + (f', Retry-After {retry}' if retry else ''))
        # the right key does not lift a limit that is already in force
        status, retry, _ = direct(base, '/plinth/v1/status', key=MKEY)
        out.append(status)
        lines.append(f'the right key while limited: {status}' + (f', Retry-After {retry}' if retry else ''))
        for i in range(5):
            status, retry, _ = direct(base, '/plinth/v1/admin/login', method='POST', body=(f'{{"key":"wrong-login-{i}"}}').encode())
            out.append(status)
            lines.append(f'wrong management key at the login {i + 1}: {status}' + (f', Retry-After {retry}' if retry else ''))
        status, retry, _ = direct(base, '/plinth/v1/admin/login', method='POST', body=(f'{{"key":"{MKEY}"}}').encode())
        out.append(status)
        lines.append(f'the right key at the login while locked: {status}' + (f', Retry-After {retry}' if retry else ''))
    finally:
        stop(proc)
    return lines, out


def run(exe):
    fixture_proc, fixture_base = fixture(exe)
    relay, base = relay_to(fixture_base)
    requests = relay.requests
    r = {'pages': [], 'login': None, 'login_again': None, 'errors': [], 'console': []}
    try:
        with sync_playwright() as pw:
            browser = pw.chromium.launch(channel='msedge')
            # One context is one browser profile: the four pages are tabs that share the session cookie, as a person's
            # four tabs do. (`browser.new_page()` would put each in its own context with its own cookies.)
            context = browser.new_context(viewport={'width': 1280, 'height': 850}, locale='en-US')
            # Four tabs are open, nobody has signed in. Nothing may reach the management routes yet.
            requests.set_phase('pre')
            pages = []
            for i in range(4):
                page = context.new_page()
                page.set_default_timeout(8000)
                page.on('pageerror', lambda e: r['errors'].append(str(e)))
                page.on('console', lambda m: r['console'].append(m.text) if m.type == 'error' else None)
                page.goto(base + '/admin')
                page.wait_for_selector('#logininput', state='visible')
                pages.append(page)
            r['pages'] = pages
            r['had_form'] = all(visible(p, '#logininput') for p in pages)
            pages[0].wait_for_timeout(2000)
            r['pre_buttons'] = [(visible(p, '#refresh') and not p.is_disabled('#refresh'), visible(p, '#audit-refresh') and not p.is_disabled('#audit-refresh')) for p in pages]
            pages[0].screenshot(path=OUT / 'before-four-tabs.png', full_page=True)

            # The first tab signs in with the fixture's synthetic key.
            requests.set_phase('login')
            r['login'] = login(pages[0])
            pages[0].wait_for_selector('#login', state='hidden')
            requests.set_phase('poll')
            pages[0].wait_for_timeout(6000)
            pages[0].screenshot(path=OUT / 'after-login.png', full_page=True)

            if QUICK:
                requests.set_phase('end')
                r['quick'] = True
                r['shows'] = [what_the_tab_shows(p) for p in pages]
                context.close()
                browser.close()
                return r, requests

            # The other tabs learn the sign-in from the shared cookie; a shown tab catches up at once.
            requests.set_phase('catch-up')
            caught = []
            for p in pages[1:]:
                p.bring_to_front()
                caught.append(wait_for(p, lambda p=p: not visible(p, '#logininput') and status_loaded(p), timeout=75000))
            r['caught_up'] = caught
            if any(caught):
                pages[-1].screenshot(path=OUT / 'after-other-tabs.png', full_page=True)

            # A logout, then the second sign-in in another tab: every tab must come back through the shared cookie.
            requests.set_phase('logout')
            pages[0].bring_to_front()
            pages[0].click('#logout')
            wait_for(pages[0], lambda: visible(pages[0], '#logininput'), timeout=15000)
            wait_for(pages[1], lambda: visible(pages[1], '#logininput'), timeout=15000)
            r['second_form'] = visible(pages[1], '#logininput')
            if r['second_form']:
                requests.set_phase('relogin')
                pages[1].bring_to_front()
                r['login_again'] = login(pages[1])
                pages[1].wait_for_selector('#login', state='hidden')
                pages[1].wait_for_timeout(3000)
                requests.set_phase('recover')
                r['recovered'] = []
                for i in (0, 2, 3):
                    pages[i].bring_to_front()
                    r['recovered'].append(wait_for(pages[i], lambda p=pages[i]: not visible(p, '#logininput') and status_loaded(p), timeout=75000))
                pages[1].screenshot(path=OUT / 'after-relogin.png', full_page=True)
            requests.set_phase('end')
            r['shows'] = [what_the_tab_shows(p) for p in pages]
            context.close()
            browser.close()
    finally:
        relay.shutdown()
        relay.server_close()
        stop(fixture_proc)

    # The gateway's own limits, on a fixture nothing above has touched.
    r['wrong_lines'], r['wrong_statuses'] = wrong_keys_still_limited(exe)
    return r, requests


def counted(entries):
    return collections.Counter((m, p, s) for _, _, m, p, s in entries)


def report(r, requests):
    pre = requests.between('pre')
    login_phase = requests.between('login')
    poll = requests.between('poll')
    catch = requests.between('catch-up')
    logout = requests.between('logout')
    relogin = requests.between('relogin', 'recover')
    everything = requests.entries
    mgmt = lambda e: e[3].startswith('/plinth/v1/')
    icons = lambda e: e[3] in ICONS
    pre_management = [e for e in pre if mgmt(e)]
    pre_icon = [e for e in pre if icons(e)]
    pre_other = [e for e in pre_management if e[3] != '/plinth/v1/admin/session']
    allowed_pre = [e for e in pre_management if e[3] == '/plinth/v1/admin/session']
    statuses = lambda entries: [s for _, _, m, p, s in entries if mgmt((None, None, m, p, s))]
    y = [
        f'sign-in: {r["login"]}, the second sign-in after a logout: {r.get("login_again")}',
        f'the four tabs before the sign-in: {len(pre_management)} management requests, {len(pre_icon)} root icon requests',
        '  management before the sign-in: ' + str(counted(pre_management)),
        '  root icon before the sign-in: ' + str(counted(pre_icon)),
        '  buttons that read enabled before the sign-in: ' + str(r['pre_buttons']),
        '  the sign-in button was pressed; every tab had the sign-in form: ' + str(r.get('had_form')),
        f'after the first sign-in (6 s): {counted(poll)}',
        f'other tabs caught up through the shared cookie: {r.get("caught_up")}; their requests: {counted(catch)}',
        f'after the logout: the second tab showed its form: {r.get("second_form")}; its requests: {counted(logout)}',
        f'the second sign-in was answered {r.get("login_again")}; the other tabs recovered: {r.get("recovered")}',
        f'after the second sign-in: {counted(relogin)}',
        f'what each tab shows at the end: {r["shows"]}',
    ]
    y.extend('  ' + line for line in r.get('wrong_lines', []))
    if r['errors']:
        y.append('page errors: ' + str(r['errors'][:5]))
    csp = [m for m in r['console'] if 'Content Security Policy' in m]
    if csp:
        y.append('CSP console: ' + str(csp[:5]))
    wrong = r.get('wrong_statuses') or []
    okay = (
        r['login'] == 200
        and len(allowed_pre) >= 4 and all(s == 200 for _, _, _, _, s in allowed_pre)
        and not pre_other and not pre_icon
        and all(not refresh and not audit for refresh, audit in r['pre_buttons'])
        and r['pre_buttons']
        and poll and all(s == 200 for s in statuses(poll))
        and catch and all(s == 200 for s in statuses(catch))
        and r.get('second_form') is True
        and r.get('login_again') == 200
        and r.get('recovered') and all(r['recovered'])
        and relogin and all(s == 200 for s in statuses(relogin))
        and all(show in ('dashboard', 'sign-in form') for show in r['shows'])
        and len(wrong) == 18
        and wrong[:10] == [401] * 10
        and wrong[10] == 429
        and wrong[11] == 429
        and wrong[12:17] == [401] * 5
        and wrong[17] == 429
        and not r['errors'] and not [m for m in r['console'] if 'Content Security Policy' in m]
    )
    y.append('result: PASSED' if okay else 'result: FAILED')
    (OUT / 'timeline.txt').write_text('\n'.join(f'{ph:9s} {t:9.3f} {m} {p} -> {s}' for ph, t, m, p, s in everything) + '\n', encoding='utf-8')
    (OUT / 'summary.txt').write_text('\n'.join(y) + '\n', encoding='utf-8')
    print('\n'.join(y), flush=True)
    return 0 if okay else 1


if __name__ == '__main__':
    r, requests = run(ARGS[0])
    sys.exit(report(r, requests))
