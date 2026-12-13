"""The harness of the Python proofs of the LAN chat gateway (proof-key-rotation.py, proof-admin-session-limit.py):
the fake inference end, the ignored `rotation_fixture` of crates/plinth-engines/tests/lan_chat.rs (the real gateway in
key mode on an ephemeral loopback port, with its settings and library in folders of its own), and a driver for a `/chat`
tab and one for an `/admin` tab.

The keys are generated for each run and stay in memory: nothing here prints one, and neither may a proof. The drivers
read a key only to type it into the page's own form.
"""
import json
import os
import secrets
import subprocess
import time
from http.server import BaseHTTPRequestHandler
from urllib.parse import urlparse

from playwright.sync_api import expect

REPLY = '记住了。'


class Engine(BaseHTTPRequestHandler):
    """The fake inference end on a loopback port of zero: it counts what reaches it and must never be handed a credential."""
    requests = []
    leaks = []

    def log_message(self, *args):
        pass

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get('Content-Length', 0)))
        if self.path != '/v1/chat/completions' or any(h in self.headers for h in ['x-plinth-chat', 'cookie', 'authorization']):
            Engine.leaks.append(self.path)
        Engine.requests.append(json.loads(body))
        data = (''.join('data: ' + json.dumps(event, ensure_ascii=False) + '\n\n' for event in [
            {'choices': [{'delta': {'content': REPLY}}]},
            {'choices': [], 'usage': {'total_tokens': 96}},
        ]) + 'data: [DONE]\n\n').encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def browser_args():
    """Edge with its hardware acceleration off, and every address but this PC's own routed to a closed loopback port:
    the browser can reach the gateway and nothing else."""
    return ['--disable-gpu', '--proxy-server=http://127.0.0.1:9']


class Fixture:
    """The gateway fixture. `keys` holds the four keys of a run: the two it starts with and the two a proof rotates to."""
    def __init__(self, exe, engine_port, scratch):
        self.keys = dict(access=secrets.token_urlsafe(32), management=secrets.token_urlsafe(32),
                         access_2=secrets.token_urlsafe(32), management_2=secrets.token_urlsafe(32))
        env = {k: v for k, v in os.environ.items() if k != 'PLINTH_TEST_WIDE_BIND'}
        env.update(PLINTH_CHAT_FIXTURE_PORT=str(engine_port), PLINTH_ROTATION_ACCESS_KEY=self.keys['access'],
                   PLINTH_ROTATION_MANAGEMENT_KEY=self.keys['management'],
                   # the fixture keeps its settings in a folder of its own; these only keep any other reader off the real profile
                   PLINTH_DATA_DIR=str(scratch), PLINTH_LOCK_DIR=str(scratch / 'locks'))
        self.proc = subprocess.Popen([exe, '--ignored', '--exact', 'rotation_fixture', '--nocapture', '--test-threads=1'],
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                     text=True, encoding='utf-8', errors='replace', env=env)
        self.base = None
        for line in self.proc.stdout:
            if 'CHAT_FIXTURE=' in line:
                self.base = line.split('=', 1)[1].strip()
                break
        if not self.base or not self.base.startswith('http://127.0.0.1:'):
            self.proc.kill()
            raise RuntimeError('the gateway fixture did not come up on 127.0.0.1')

    def stop(self):
        """Tells the fixture the run is over and returns what it printed as it went. The fixture prints no key."""
        try:
            self.proc.stdin.close()
        except OSError:
            pass
        rest = self.proc.stdout.read()
        return rest + f'\nFIXTURE_EXIT {self.proc.wait(timeout=60)}\n'


class Tab:
    """A page in a browser profile of its own: nothing it keeps is shared with another tab. `out` is where its pictures go."""
    out = None

    def __init__(self, browser, name, viewport, locale, touch, dpr=None):
        self.name, self.errors = name, []
        options = dict(viewport=viewport, locale=locale, is_mobile=touch, has_touch=touch)
        if dpr:
            options['device_scale_factor'] = dpr
        self.context = browser.new_context(**options)
        self.p = self.context.new_page()
        self.p.set_default_timeout(8000)
        self.p.on('pageerror', lambda e: self.errors.append(str(e)))

    def shot(self, name, selector=None):
        """A picture of the page, or of one card of it: never of a card that shows an address."""
        target = self.p.locator(selector) if selector else self.p
        target.screenshot(path=str(self.out / f'{self.name}-{name}.png'))


class Words:
    """What the chat page says in each of its two languages."""
    def __init__(self, zh):
        self.wrong = '访问密钥不正确' if zh else 'Incorrect access key'
        self.ask = '请输入访问密钥' if zh else 'Enter the access key'
        self.send = '发送' if zh else 'Send'


class Chat(Tab):
    """A `/chat` tab. `tokens` holds the session value each inference request carried, to be compared, never printed."""
    def __init__(self, browser, base, name, viewport, locale, touch, dpr=None):
        super().__init__(browser, name, viewport, locale, touch, dpr)
        self.w = Words(locale.startswith('zh'))
        self.enter = not touch
        self.tokens = []
        self.p.on('request', lambda r: self.tokens.append(r.headers.get('x-plinth-chat')) if r.url.endswith('/v1/chat/completions') else None)
        self.p.goto(base + '/chat')
        expect(self.login).to_be_visible()

    @property
    def login(self):
        return self.p.locator('#login')

    @property
    def notice(self):
        return self.p.locator('#notice')

    @property
    def draft(self):
        return self.p.locator('#draft')

    @property
    def log(self):
        return self.p.locator('#log')

    def unlock(self, key, works):
        """Type a key into the form and press Connect."""
        self.p.fill('#key', key)
        with self.p.expect_response(lambda r: r.url.endswith('/chat/session')) as asked:
            self.p.click('#unlock')
        assert asked.value.status == (200 if works else 401), (self.name, asked.value.status)
        if works:
            expect(self.login).to_be_hidden()
        else:
            expect(self.notice).to_contain_text(self.w.wrong)
            expect(self.login).to_be_visible()

    def send(self, text):
        """Put words in the composer and press Send (Enter on a keyboard, the button on a phone viewport). Returns the
        status of the session request the page makes first."""
        self.draft.fill(text)
        with self.p.expect_response(lambda r: r.url.endswith('/chat/session')) as asked:
            self.p.press('#draft', 'Enter') if self.enter else self.p.click('#send')
        return asked.value.status

    def turn(self, text):
        """A send that is answered."""
        with self.p.expect_response(lambda r: r.url.endswith('/v1/chat/completions')) as answered:
            assert self.send(text) == 200, self.name
        assert answered.value.status == 200, (self.name, answered.value.status)
        expect(self.p.locator('#send')).to_have_text(self.w.send)
        expect(self.log.locator('article').last).to_contain_text(REPLY)

    def stored(self):
        """What the page kept in the browser: a chat session lives in the page's memory only."""
        return self.p.evaluate('localStorage.length + sessionStorage.length') + len(self.context.cookies())


class Admin(Tab):
    """An `/admin` tab. `seen` holds (seconds since it opened, method, path, status) of every management request the page
    made: never a body."""
    def __init__(self, browser, base, name, viewport, touch=False):
        super().__init__(browser, name, viewport, 'zh-CN', touch)
        self.started = time.monotonic()
        self.dialogs, self.seen = [], []
        # The dashboard's status read makes the gateway list this PC's graphics cards (through nvidia-smi). A proof does
        # not ask the card, so this one route is answered here, with the gateway's own shape and no card. The sign-in, the
        # session, the settings and the audit are the gateway's own answers.
        authority = urlparse(base).netloc
        status = json.dumps({'gateway': 'ok', 'listen': authority, 'port': urlparse(base).port, 'backend': None,
                             'lan': {'enabled': True, 'require_key': True}, 'load': {'state': 'idle'},
                             'clients': [], 'recent_log': [], 'gpu': {'source': 'none', 'gpus': [], 'ram': None}})
        self.p.route('**/plinth/v1/status', lambda route: route.fulfill(status=200, content_type='application/json', body=status))
        self.p.on('dialog', self.answer)
        self.p.on('response', self.note)
        self.p.goto(base + '/admin')
        expect(self.login).to_be_visible()

    def answer(self, dialog):
        self.dialogs.append(dialog.message)
        dialog.accept()

    def note(self, response):
        path = urlparse(response.url).path
        if path.startswith('/plinth/v1/'):
            self.seen.append((round(time.monotonic() - self.started, 1), response.request.method, path, response.status))

    @property
    def login(self):
        return self.p.locator('#login')

    def sign_in(self, key, works):
        """Type the management key into the sign-in form."""
        self.p.fill('#logininput', key)
        with self.p.expect_response(lambda r: r.url.endswith('/plinth/v1/admin/login')) as sent:
            self.p.click('#loginform button')
        assert sent.value.status == (200 if works else 401), (self.name, sent.value.status)
        if works:
            expect(self.login).to_be_hidden()
            expect(self.p.locator('#session-pill')).to_be_visible()
            expect(self.p.locator('#settings-save')).to_be_enabled()
        else:
            expect(self.p.locator('#login-error')).to_contain_text('密钥不对')
            expect(self.login).to_be_visible()

    def rotate(self, field, key, notice):
        """Type a new key into the settings form and save. Returns the patch the page sent and the answer's text."""
        self.p.fill(field, key)
        with self.p.expect_response(lambda r: r.url.endswith('/plinth/v1/admin/settings') and r.request.method == 'POST') as saved:
            self.p.click('#settings-save')
        r = saved.value
        assert r.status == 200, (self.name, r.status)
        patch, body = json.loads(r.request.post_data), r.text()
        expect(self.p.locator('#settings-saved')).to_be_visible()
        expect(self.p.locator('#settings-invalid')).to_contain_text(notice)
        expect(self.login).to_be_visible()
        expect(self.p.locator(field)).to_have_value('')
        return patch, body

    def reached(self):
        """The requests that reached the gateway's key rules: every management route but the three of the session itself
        (which are answered before them) and the status read (which the proof answers)."""
        own = ('/plinth/v1/admin/login', '/plinth/v1/admin/logout', '/plinth/v1/admin/session', '/plinth/v1/status')
        return [s for s in self.seen if s[2] not in own]

    def timeline(self):
        """The same requests as one line: the second, the method, the route and the status."""
        return '; '.join(f'{t:.1f} s {m} {p.split("/plinth/v1")[-1]} {s}' for t, m, p, s in self.reached())

    def cookie_names(self):
        return sorted(c['name'] for c in self.context.cookies())
