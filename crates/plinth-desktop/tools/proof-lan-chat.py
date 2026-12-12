"""Run with Python Playwright and the path to cargo's lan_chat test executable.
Only ephemeral loopback sockets, synthetic text and disposable browser profiles.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import threading
import time
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from playwright.sync_api import sync_playwright, expect

ui = Path(__file__).resolve().parents[1] / 'ui'
out = Path('target/lan-chat-evidence').resolve()
out.mkdir(exist_ok=True, parents=True)
requests = []
mode = 'ok'
disconnected = threading.Event()


class Engine(SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=str(ui), **kwargs)

    def log_message(self, *args):
        pass

    def do_POST(self):
        assert self.path == '/v1/chat/completions'
        assert not any(h in self.headers for h in ['x-plinth-chat', 'cookie', 'authorization'])
        req = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        requests.append(req)
        summary = 'max_tokens' in req
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()

        def emit(event):
            self.wfile.write(('data: ' + json.dumps(event) + '\n\n').encode())
            self.wfile.flush()

        try:
            if mode == 'reply-error':
                emit({'choices': [{'delta': {'content': '等待失败'}}]})
                time.sleep(.7)
                emit({'error': {'message': 'fixture'}})
                return
            if mode == 'fail' and summary:
                emit({'error': {'message': 'fixture'}})
                return
            if mode == 'slow':
                for _ in range(100):
                    emit({'choices': [{'delta': {'content': '正在生成'}}]})
                    time.sleep(.08)
            answer = '项目代号是北辰。' if summary else '明白了，' + ('项目代号是北辰。' if len(req['messages']) > 1 else '我会记住这个代号。')
            for piece in [answer[:4], answer[4:]]:
                emit({'choices': [{'delta': {'content': piece}}]})
                time.sleep(.12)
            emit({'choices': [], 'usage': {'total_tokens': 1528 if len(req['messages']) == 3 else 96}})
            self.wfile.write(b'data: [DONE]\n\n')
        except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError):
            disconnected.set()


def mobile(browser, base):
    global mode
    p = browser.new_page(viewport={'width': 360, 'height': 780}, locale='zh-CN', is_mobile=True, has_touch=True)
    p.on('pageerror', lambda e: print('page error', e))
    p.set_default_timeout(6000)
    p.goto(base + '/chat')
    for key in ['incorrect', 'test-access-key-0123456789abcdef']:
        p.fill('#key', key)
        p.click('#unlock')
        if key == 'incorrect':
            expect(p.locator('#notice')).to_contain_text('不正确')
    expect(p.locator('#model')).to_contain_text('Qwen4')
    assert not p.evaluate('localStorage.length + sessionStorage.length')
    for text in ['请记住，项目代号是北辰。', '我们刚才确定了什么？']:
        p.fill('#draft', text)
        p.click('#send')
        expect(p.locator('#send')).to_have_text('发送')
    expect(p.locator('#usage')).to_contain_text('1528 / 1536 · 剩余 8')
    expect(p.locator('#notice')).to_contain_text('下一轮')
    assert len(requests) == 2
    p.fill('#draft', '这个代号怎么写？')
    assert p.evaluate('document.documentElement.scrollWidth <= innerWidth')
    p.screenshot(path=out/'mobile-warning.png')
    before = p.inner_text('#log')
    mode = 'fail'
    p.click('#compact')
    expect(p.locator('#notice')).to_contain_text('已保留')
    assert p.inner_text('#log') == before
    expect(p.locator('#usage')).to_contain_text('1528 / 1536')
    p.screenshot(path=out/'mobile-failed.png')
    mode = 'slow'
    p.click('#compact')
    expect(p.locator('#notice')).to_contain_text('正在总结')
    p.wait_for_timeout(250)
    p.click('#send')
    assert p.inner_text('#log') == before
    expect(p.locator('#usage')).to_contain_text('1528 / 1536')
    assert disconnected.wait(3)
    disconnected.clear()
    mode = 'ok'
    p.click('#compact')
    expect(p.locator('.system')).to_contain_text('北辰')
    expect(p.locator('#draft')).to_have_value('这个代号怎么写？')
    print('mobile after compaction', p.inner_text('#usage'), flush=True)
    assert '≈' in p.inner_text('#usage') and '1528' not in p.inner_text('#usage')
    expect(p.locator('#notice')).to_be_empty()
    p.screenshot(path=out/'mobile-compacted.png')
    p.click('#send')
    expect(p.locator('#send')).to_have_text('发送')
    history = requests[-1]['messages']
    assert [m['role'] for m in history] == ['system', 'user', 'assistant', 'user']
    assert history[1]['content'] == '我们刚才确定了什么？' and '请记住' not in str(history)
    expect(p.locator('#usage')).to_have_text('上下文 96 / 1536 · 剩余 1440')
    p.screenshot(path=out/'mobile-followup.png')
    mode = 'slow'
    p.fill('#draft', '再说一次')
    p.click('#send')
    expect(p.locator('#log')).to_contain_text('正在生成')
    p.fill('#draft', '新草稿')
    p.click('#send')
    assert disconnected.wait(3)
    expect(p.locator('#draft')).to_have_value('新草稿')
    expect(p.locator('.unsent')).to_contain_text('再说一次')
    p.screenshot(path=out/'mobile-retry.png')
    mode = 'reply-error'
    p.click('.unsent button')
    expect(p.locator('#log')).to_contain_text('等待失败')
    p.fill('#draft', '更新后的草稿')
    expect(p.locator('#notice')).to_contain_text('生成失败')
    expect(p.locator('.unsent')).to_contain_text('再说一次')
    expect(p.locator('#draft')).to_have_value('更新后的草稿')
    mode = 'ok'
    p.click('.unsent button')
    expect(p.locator('.unsent')).to_have_count(0)
    expect(p.locator('#send')).to_have_text('发送')
    assert requests[-1]['messages'][-1]['content'] == '再说一次'
    expect(p.locator('#draft')).to_have_value('更新后的草稿')
    expect(p.locator('#send')).to_have_text('发送')
    p.context.set_offline(True)
    expect(p.locator('#notice')).to_contain_text('同一网络')
    p.context.set_offline(False)
    p.click('#retry')
    expect(p.locator('#notice')).to_be_empty()
    # A gateway without a reported limit must never offer a guessed summary budget.
    p.route('**/chat/session', lambda route: route.fulfill(json={
        'model': {'id': 'unknown', 'name': 'Unknown', 'generation': '2', 'context': None}}))
    p.click('#reset')
    expect(p.locator('#usage')).to_contain_text('上下文上限未知')
    expect(p.locator('#compact')).to_be_hidden()
    p.close()
    print('Mobile login, streaming, cancellation, rollback, reconnect and follow-up passed.')


def desktop(browser, url):
    p = browser.new_page(viewport={'width': 1280, 'height': 850}, locale='en-US')
    p.on('pageerror', lambda e: print('desktop error', e))
    p.route('**/js/main.js', lambda route: route.fulfill(content_type='application/javascript', body=''))
    p.goto(url)
    p.evaluate("""async () => {
      const handlers = {};
      window.sent = [];
      window.__TAURI__ = { core: { invoke: async (cmd, args) => {
        if (cmd === 'firewall_check') return {checked:true, rule_exists:true};
        if (cmd === 'chat_send') {
          sent.push(args.req);
          const id = 'fixture-' + sent.length;
          handlers['chat://delta']({payload:{id, done:true, delta:'The project is called Polaris.', total_tokens:96}});
          return id;
        }
        return {};
      } }, event: {listen: async (name, fn) => { handlers[name] = fn; }} };
      const i = await import('/js/i18n.js');
      await i.loadCatalogs();
      i.setLanguage('en');
      const {S, wire} = await import('/js/store.js');
      await wire();
      const chat = await import('/js/screens/chat.js');
      S.instance = {state:'running', name:'Qwen4 (fixture)', alias:'fixture', ctx:1536};
      S.settings = {};
      S.chat.messages = ['Remember the project name, Polaris.', 'Got it.', 'What did we decide?', 'We chose Polaris.'].map((content,n) =>
        ({content, role:n%2?'assistant':'user', done:true, stats:n===3?{total_tokens:1528}:null}));
      document.querySelector('[data-view=chat]').hidden = false;
      document.addEventListener('input', chat.onInput);
      document.addEventListener('click', e => {
        const b = e.target.closest('[data-action]');
        if (b) chat.actions[b.dataset.action]?.(b);
      });
      chat.render();
    }""")
    p.fill('#chat-in', 'How do you spell it?')
    expect(p.locator('#chat-space')).to_contain_text('1528 / 1536')
    expect(p.locator('#chat-space')).to_contain_text('8 left')
    p.screenshot(path=out/'desktop-warning.png')
    p.click('[data-action=chat-compact]')
    expect(p.locator('#chat-in')).to_have_value('How do you spell it?')
    expect(p.locator('#chat-list details')).to_have_count(1)
    print('desktop after compaction', p.inner_text('#chat-space'), flush=True)
    assert '≈' in p.inner_text('#chat-space') and '1528' not in p.inner_text('#chat-space')
    expect(p.locator('#chat-list')).to_contain_text('1528')
    p.screenshot(path=out/'desktop-compacted.png')
    p.click('#chat-send')
    assert p.evaluate('sent[1].messages.map(m=>m.role)') == ['system', 'user', 'assistant', 'user']
    expect(p.locator('#chat-space')).to_contain_text('Context 96 / 1536 · 1440 left')
    p.screenshot(path=out/'desktop-followup.png')
    copied = p.evaluate("""async () => {
      const {S} = await import('/js/store.js');
      const settings = await import('/js/screens/settings.js');
      const {copyButton} = await import('/js/util.js');
      S.remote = {enabled:true, live_remote:true, port:17870, urls:['http://192.168.1.12:17870/v1'],
        addresses:[{ip:'192.168.1.12', adapter:'Wi-Fi', recommended:true}]};
      document.querySelector('[data-view=chat]').hidden = true;
      document.querySelector('[data-view=settings]').hidden = false;
      settings.render();
      await new Promise(resolve => setTimeout(resolve, 500));
      const btn = document.querySelector('[data-copy$="/chat"]');
      btn.scrollIntoView({block:'center'});
      let value;
      Object.defineProperty(navigator, 'clipboard', {value:{writeText: async text => {value=text;}}});
      await copyButton(btn, btn.dataset.copy);
      return value;
    }""")
    assert copied == 'http://192.168.1.12:17870/chat'
    p.wait_for_timeout(350)
    p.screenshot(path=out/'desktop-address.png')
    p.close()
    print('Desktop real UI with fixture IPC passed.')


if __name__ == '__main__':
    server = ThreadingHTTPServer(('127.0.0.1', 0), Engine)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    proc = subprocess.Popen([sys.argv[1], '--ignored', '--exact', 'browser_fixture', '--nocapture'],
                            stdout=subprocess.PIPE, text=True,
                            env=dict(os.environ, PLINTH_CHAT_FIXTURE_PORT=str(server.server_port)))
    try:
        base = next(line.split('=', 1)[1].strip() for line in proc.stdout if 'CHAT_FIXTURE=' in line)
        with sync_playwright() as pw:
            browser = pw.chromium.launch(channel='msedge')
            mobile(browser, base)
            desktop(browser, 'http://127.0.0.1:' + str(server.server_port))
            browser.close()
    finally:
        proc.terminate()
        proc.wait()
        server.shutdown()
