"""Run from the repository root with Python Playwright, a local Chromium, and the path to cargo's lan_chat test
executable.

The /chat page in a short, phone-landscape viewport: the composer and Send must stay above the visible bottom, the
history must scroll, and the draft and focus must survive a rotation, a keyboard-sized visual viewport, a 1528/1536
warning and a long draft. The second half repeats the layout at a phone portrait and at a desktop viewport, in Chinese
and English, and exercises the summary control and Stop at the phone landscape.

Only ephemeral loopback sockets, synthetic text, generated fixture keys (never printed) and disposable browser
profiles. The gateway is the product's own fixture; the inference end is a fake server on 127.0.0.1. The browser is
started with its proxy pointed at a closed loopback port, so it cannot reach anything but this PC. This is a desktop
Chromium told to use a phone viewport: no phone, no AVD, no Android Chrome, no LAN.

PLINTH_CHROMIUM may name the Chromium executable when Playwright's own download is absent. Without it Playwright's
default Chromium is used. The viewport heights are CSS pixels, not the phone's physical pixels: 914 x 331 is the
2400 x 1080 / 2.625 screen after 80 CSS px of browser chrome; the page's own screenshot geometry on the Android run
matched 914 x 347, so both are measured.
"""
import json
import os
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from playwright.sync_api import sync_playwright, expect

sys.dont_write_bytecode = True

from lan_chat_harness import REPLY, Chat, Fixture, Tab, browser_args

out = Path('target/chat-rotation-evidence').resolve()
out.mkdir(parents=True, exist_ok=True)
Tab.out = out
LONG = '这个代号怎么写？' + ' 长草稿' * 35
PORTRAIT = {'width': 360, 'height': 780}
LANDSCAPE = {'width': 914, 'height': 331}
LANDSCAPE_PAGE = {'width': 914, 'height': 347}
KEYBOARD = {'width': 914, 'height': 200}
LANDSCAPE_IME = {'width': 914, 'height': 70}
SHOTS = []


class Engine(BaseHTTPRequestHandler):
    """The fake inference end. It counts requests, checks that no credential reaches it, and can stream slowly."""
    requests = []
    leaks = []
    mode = 'ok'
    disconnected = threading.Event()

    def log_message(self, *args):
        pass

    def emit(self, event):
        self.wfile.write(('data: ' + json.dumps(event, ensure_ascii=False) + '\n\n').encode())
        self.wfile.flush()

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get('Content-Length', 0)))
        if self.path != '/v1/chat/completions' or any(
                h in self.headers for h in ['x-plinth-chat', 'cookie', 'authorization']):
            Engine.leaks.append(self.path)
        request = json.loads(body)
        Engine.requests.append(request)
        summary = 'max_tokens' in request
        mode = Engine.mode
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        try:
            if mode == 'fail' and not summary:
                self.emit({'choices': [{'delta': {'content': '等待失败'}}]})
                time.sleep(.4)
                self.emit({'error': {'message': 'fixture'}})
                return
            if mode == 'slow' and not summary:
                for _ in range(120):
                    self.emit({'choices': [{'delta': {'content': '正在生成'}}]})
                    time.sleep(.08)
                return
            if mode == 'slow-summary' and summary:
                time.sleep(3)
            self.emit({'choices': [{'delta': {'content': '北辰。' if summary else REPLY}}]})
            if not summary:
                # The last completed turn is the one whose usage the page reports as the context count.
                total = 1528 if len(request['messages']) >= 3 else 96
                self.emit({'choices': [], 'usage': {'total_tokens': total}})
            self.wfile.write(b'data: [DONE]\n\n')
        except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError):
            Engine.disconnected.set()


def page_numbers(page):
    """The visible geometry, in CSS px. Coordinates are those of the page's own viewport."""
    return page.evaluate('''() => {
      const rect = e => { const b = e.getBoundingClientRect(); return {t:b.top, b:b.bottom, l:b.left, r:b.right,
        h:b.height, w:b.width}; };
      const id = n => rect(document.getElementById(n));
      const hit = e => { const b = e.getBoundingClientRect();
        const at = document.elementFromPoint((b.left+b.right)/2, (b.top+b.bottom)/2);
        return !!at && (at === e || e.contains(at)); };
      const log = document.getElementById('log'), brief = document.getElementById('brief');
      const draft = document.getElementById('draft');
      return {inner:[innerWidth, innerHeight], vv:[visualViewport.width, visualViewport.height],
        dpr:devicePixelRatio, main:rect(document.querySelector('main')), header:rect(document.querySelector('header')),
        section:rect(document.querySelector('section')), footer:rect(document.querySelector('footer')),
        log:id('log'), logScroll:[log.scrollTop, log.scrollHeight, log.clientHeight],
        logStyle:getComputedStyle(log).overflowY,
        brief:id('brief'), briefScroll:[brief.scrollTop, brief.scrollHeight, brief.clientHeight],
        composer:id('composer'), draft:id('draft'), send:id('send'), compact:id('compact'), usage:id('usage'),
        notice:id('notice'), doc:[document.documentElement.scrollWidth, document.documentElement.scrollHeight,
          document.body.scrollWidth, document.body.scrollHeight],
        draftScroll:[draft.scrollTop, draft.scrollHeight, draft.clientHeight], active:document.activeElement?.id,
        sendText:document.getElementById('send').textContent,
        hit:{draft:hit(document.getElementById('draft')), send:hit(document.getElementById('send')),
          compact:hit(document.getElementById('compact'))}};
    }''')


def check_layout(page, where, min_log=1.0, expect_summary=True, expect_focus=True, expect_draft_scroll=True,
                 log_overflow=None):
    """Every necessary control is inside the visible viewport at its 46 px touch height, and the log really scrolls."""
    m = page_numbers(page)
    inner_w, inner_h = m['inner']
    assert abs(m['main']['h'] - inner_h) <= 1.5, (where, 'the shell is not the visible height', m['main'], m['inner'])
    assert m['main']['b'] <= inner_h + .5, (where, 'the shell ends below the viewport', m['main'])
    assert m['footer']['b'] <= inner_h + .5, (where, 'the footer ends below the viewport', m['footer'])
    assert m['doc'][0] <= inner_w + .5, (where, 'horizontal overflow', m['doc'][0], inner_w)
    for name in ('composer', 'draft', 'send'):
        r = m[name]
        assert r['t'] >= -.5 and r['b'] <= inner_h + .5, (where, name, 'outside the viewport', r, inner_h)
        assert r['h'] >= 45.5, (where, name, 'touch target shrank', r)
    assert m['hit']['draft'] and m['hit']['send'], (where, 'the composer is covered', m['hit'])
    if expect_focus:
        assert m['active'] == 'draft', (where, 'the draft lost focus', m['active'])
    if expect_draft_scroll:
        assert m['draftScroll'][1] > m['draftScroll'][2], (where, 'the long draft does not scroll inside', m['draftScroll'])
    assert m['log']['h'] >= min_log, (where, 'the log has no visible area', m['log'])
    assert m['logStyle'] == 'auto', (where, 'the history has no scroll container', m['logStyle'])
    if log_overflow is None:
        log_overflow = inner_h < 600
    if log_overflow:
        assert m['logScroll'][1] > m['logScroll'][2] + 1, (where, 'the history is not scrollable', m['logScroll'])
    if expect_summary:
        for name in ('notice', 'usage', 'compact'):
            r = m[name]
            assert r['h'] > 0 and r['t'] >= -.5 and r['b'] <= inner_h + .5, (where, name, 'not visible', r, inner_h)
        assert m['compact']['h'] >= 45.5, (where, 'the summary target shrank', m['compact'])
    return m


def resize(page, size):
    page.set_viewport_size(size)
    page.wait_for_timeout(350)


def fill_long(page):
    page.fill('#draft', LONG)
    assert page.locator('#draft').input_value() == LONG
    assert page.evaluate("document.activeElement.id") == 'draft'


def two_turns(chat, turns):
    for text in turns:
        chat.turn(text)
    expect(chat.notice).to_contain_text('下一轮可能放不下。' if chat.w.ask.startswith('请') else 'The next turn may not fit.')
    usage = chat.p.inner_text('#usage')
    assert '1528 / 1536' in usage and ('剩余 8' in usage or '8 left' in usage), usage
    return usage


def scenario(browser, base, key, name, locale, viewport, touch=True, dpr=2.625):
    """A fresh page signs in, takes two turns, reaches the 1528/1536 warning, and holds a long draft."""
    chat = Chat(browser, base, name, viewport, locale, touch, dpr=dpr)
    chat.unlock('incorrect', works=False)
    chat.unlock(key, works=True)
    expect(chat.p.locator('#model')).to_contain_text('Qwen4')
    assert chat.stored() == 0
    usage = two_turns(chat, ('请记住，项目代号是北辰。', '我们刚才确定了什么？') if locale.startswith('zh')
                      else ('Remember the project code name Polaris.', 'What did we decide?'))
    fill_long(chat.p)
    check_layout(chat.p, f'{name} warning')
    chat.shot('warning')
    SHOTS.append(f'{name}-warning.png')
    print(f'{name}: warning {usage}; composer, Send, summary and the scrolling log are inside {viewport}; '
          f'long draft focused.', flush=True)
    return chat


def rotation_checks(chat, landscape):
    """Draft and focus survive both directions; the history can be scrolled after each one; a bottom stays bottom."""
    page = chat.p
    # Two more turns give the portrait log more history than its taller viewport can show.
    for _ in range(2):
        chat.turn('再重复一次。' if chat.w.ask.startswith('请') else 'Say that again.')
    fill_long(page)
    resize(page, PORTRAIT)
    check_layout(page, f'{chat.name} portrait after rotation')
    assert page.locator('#draft').input_value() == LONG and page.evaluate('document.activeElement.id') == 'draft'
    page.evaluate("document.getElementById('log').scrollTop = 100")
    assert abs(page.evaluate("document.getElementById('log').scrollTop") - 100) <= 1, 'the portrait log did not scroll'
    page.screenshot(path=str(out / f'{chat.name}-portrait.png'))
    SHOTS.append(f'{chat.name}-portrait.png')
    resize(page, landscape)
    check_layout(page, f'{chat.name} landscape after return')
    assert page.locator('#draft').input_value() == LONG and page.evaluate('document.activeElement.id') == 'draft'
    page.evaluate("document.getElementById('log').scrollTop = 0")
    assert page.evaluate("document.getElementById('log').scrollTop") == 0, 'the landscape log did not scroll to its top'
    page.evaluate("document.getElementById('log').scrollTop = document.getElementById('log').scrollHeight")
    page.evaluate("document.getElementById('log').scrollTop = document.getElementById('log').scrollHeight")
    resize(page, PORTRAIT)
    resize(page, landscape)
    at_bottom = page.evaluate("(() => { const l = document.getElementById('log');"
                              " return l.scrollHeight - l.scrollTop - l.clientHeight; })()")
    assert at_bottom <= 2, ('a log that was at its bottom was not kept there', at_bottom)
    page.screenshot(path=str(out / f'{chat.name}-landscape-return.png'))
    SHOTS.append(f'{chat.name}-landscape-return.png')
    print(f'{chat.name}: portrait and back kept the draft, focus and a scrollable history; the log stayed at its '
          'bottom when it already was there.', flush=True)


def keyboard_checks(chat, landscape):
    """A visual viewport as short as a landscape keyboard: composer and Send stay visible and the status scrolls."""
    page = chat.p
    fill_long(page)
    resize(page, KEYBOARD)
    m = check_layout(page, f'{chat.name} keyboard', min_log=1.0, expect_summary=False)
    assert page.locator('#draft').input_value() == LONG and page.evaluate('document.activeElement.id') == 'draft'
    assert m['briefScroll'][1] > m['briefScroll'][2], 'the status block is not scrollable in the keyboard viewport'
    page.evaluate("document.getElementById('brief').scrollTop = document.getElementById('brief').scrollHeight")
    page.wait_for_timeout(100)
    m = page_numbers(page)
    # The summary is not hidden: it is the last item of the status block and is reachable by scrolling that block.
    assert m['briefScroll'][0] > 0, 'the status block did not scroll'
    assert m['compact']['h'] >= 45.5 and m['compact']['b'] <= m['brief']['b'] + 2, \
        ('the summary is unreachable with the keyboard open', m['compact'], m['brief'])
    page.screenshot(path=str(out / f'{chat.name}-keyboard.png'))
    SHOTS.append(f'{chat.name}-keyboard.png')
    # The real Android landscape IME leaves 70 CSS px, less than the header plus the composer. The header steps
    # aside, never the 46px composer: this is the geometry the phone reported.
    resize(page, LANDSCAPE_IME)
    m = check_layout(page, f'{chat.name} 70px IME', min_log=0, expect_summary=False)
    assert m['header']['h'] == 0, ('the header should step aside, not the composer', m['header'])
    assert page.locator('#draft').input_value() == LONG and page.evaluate('document.activeElement.id') == 'draft'
    page.screenshot(path=str(out / f'{chat.name}-ime-70.png'))
    SHOTS.append(f'{chat.name}-ime-70.png')
    resize(page, landscape)
    page.evaluate("document.getElementById('brief').scrollTop = 0")
    page.wait_for_timeout(100)
    check_layout(page, f'{chat.name} after keyboard')
    assert page.locator('#draft').input_value() == LONG and page.evaluate('document.activeElement.id') == 'draft'
    print(f'{chat.name}: at 914 x 200 the composer and Send stayed above the visible bottom, the draft kept focus, '
          'and the summary was one scroll of the status block away; at 914 x 70 the header stepped aside and the '
          '46px composer and Send stayed inside the IME viewport; closing it restored the warning view.', flush=True)


def streaming_and_summary(chat, landscape):
    """Stop stays visible while streaming across a rotation; the summary control is used in the short viewport."""
    page = chat.p
    Engine.mode, Engine.disconnected = 'slow', threading.Event()
    fill_long(page)
    page.click('#send')
    expect(page.locator('#send')).to_have_text('停止' if chat.w.ask.startswith('请') else 'Stop')
    page.fill('#draft', '新草稿')
    resize(page, PORTRAIT)
    resize(page, landscape)
    assert page.locator('#send').inner_text() in ('停止', 'Stop')
    check_layout(page, f'{chat.name} streaming in landscape', expect_summary=False, expect_draft_scroll=False)
    page.screenshot(path=str(out / f'{chat.name}-streaming.png'))
    SHOTS.append(f'{chat.name}-streaming.png')
    page.click('#send')
    assert Engine.disconnected.wait(4), 'the stopped stream did not disconnect'
    expect(page.locator('.unsent')).to_contain_text('长草稿')
    assert page.locator('#draft').input_value() == '新草稿'
    fill_long(page)
    check_layout(page, f'{chat.name} after stop')
    print(f'{chat.name}: streaming survived a rotation with Stop visible and tappable; stopping kept the new draft '
          'and the unsent question.', flush=True)

    log = page.locator('#log').inner_text()
    Engine.mode = 'slow-summary'
    page.click('#compact')
    expect(page.locator('#notice')).to_contain_text('正在总结' if chat.w.ask.startswith('请') else 'Summarizing')
    page.wait_for_timeout(300)
    check_layout(page, f'{chat.name} summarizing', expect_summary=False, expect_focus=False)
    page.screenshot(path=str(out / f'{chat.name}-summarizing.png'))
    SHOTS.append(f'{chat.name}-summarizing.png')
    page.click('#send')
    assert page.locator('#log').inner_text() == log and page.locator('#draft').input_value() == LONG
    Engine.mode = 'ok'
    page.click('#compact')
    expect(page.locator('.system')).to_contain_text('北辰')
    assert page.locator('#draft').input_value() == LONG
    page.click('#send')
    expect(page.locator('#send')).to_have_text('发送' if chat.w.ask.startswith('请') else 'Send')
    check_layout(page, f'{chat.name} compacted', expect_summary=False, expect_focus=False, expect_draft_scroll=False)
    page.screenshot(path=str(out / f'{chat.name}-compacted.png'))
    SHOTS.append(f'{chat.name}-compacted.png')
    print(f'{chat.name}: the summary ran, was stopped with the original history retained, then succeeded; the long '
          'draft stayed in the composer and the compacted view still fits.', flush=True)


def main(exe):
    server = ThreadingHTTPServer(('127.0.0.1', 0), Engine)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    scratch = tempfile.TemporaryDirectory(prefix='plinth-chat-rotation-')
    fixture = Fixture(exe, server.server_port, Path(scratch.name))
    try:
        with sync_playwright() as pw:
            launch = dict(args=browser_args() + ['--no-first-run'])
            if os.environ.get('PLINTH_CHROMIUM'):
                launch['executable_path'] = os.environ['PLINTH_CHROMIUM']
            browser = pw.chromium.launch(**launch)
            chats = []
            try:
                landscape_zh = scenario(browser, fixture.base, fixture.keys['access'], 'landscape-zh', 'zh-CN',
                                        LANDSCAPE)
                chats.append(landscape_zh)
                rotation_checks(landscape_zh, LANDSCAPE)
                keyboard_checks(landscape_zh, LANDSCAPE)
                streaming_and_summary(landscape_zh, LANDSCAPE)
                landscape_zh.context.close()

                portrait_zh = scenario(browser, fixture.base, fixture.keys['access'], 'portrait-zh', 'zh-CN',
                                       PORTRAIT)
                chats.append(portrait_zh)
                # The Android page's own geometry sat at 914 x 347; both short heights are measured.
                fill_long(portrait_zh.p)
                resize(portrait_zh.p, LANDSCAPE_PAGE)
                check_layout(portrait_zh.p, 'portrait-zh at 914 x 347')
                portrait_zh.p.screenshot(path=str(out / 'portrait-zh-at-347.png'))
                SHOTS.append('portrait-zh-at-347.png')
                resize(portrait_zh.p, PORTRAIT)
                check_layout(portrait_zh.p, 'portrait-zh returned')
                portrait_zh.context.close()

                portrait_en = scenario(browser, fixture.base, fixture.keys['access'], 'portrait-en', 'en-US',
                                       PORTRAIT)
                chats.append(portrait_en)
                resize(portrait_en.p, LANDSCAPE)
                check_layout(portrait_en.p, 'portrait-en at landscape')
                portrait_en.p.screenshot(path=str(out / 'portrait-en-at-landscape.png'))
                SHOTS.append('portrait-en-at-landscape.png')
                portrait_en.context.close()

                desktop_zh = scenario(browser, fixture.base, fixture.keys['access'], 'desktop-zh', 'zh-CN',
                                      {'width': 1280, 'height': 850}, touch=False, dpr=1)
                chats.append(desktop_zh)
                resize(desktop_zh.p, {'width': 1280, 'height': 400})
                check_layout(desktop_zh.p, 'desktop-zh at 1280 x 400')
                desktop_zh.p.screenshot(path=str(out / 'desktop-zh-short.png'))
                SHOTS.append('desktop-zh-short.png')
                desktop_zh.context.close()

                desktop_en = scenario(browser, fixture.base, fixture.keys['access'], 'desktop-en', 'en-US',
                                      {'width': 1280, 'height': 850}, touch=False, dpr=1)
                chats.append(desktop_en)
                desktop_en.context.close()

                assert len(Engine.requests) >= 8 and not Engine.leaks, (len(Engine.requests), Engine.leaks)
                print(f'{len(Engine.requests)} synthetic engine requests, no credential reached the engine, '
                      f'{len(SHOTS)} pictures in {out}.', flush=True)
            finally:
                browser.close()
            return 0
    finally:
        summary = fixture.stop()
        print(summary, flush=True)
        server.shutdown()
        scratch.cleanup()


if __name__ == '__main__':
    sys.exit(main(sys.argv[1]))
