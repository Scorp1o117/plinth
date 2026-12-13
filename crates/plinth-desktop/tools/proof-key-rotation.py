"""Run from the repository root with Python Playwright, Edge, and the path to cargo's lan_chat test executable.

A key rotation made on the gateway's own /admin page in a real browser, and what the /chat page does with it. The
rotation is the product's: the real gateway in key mode on an ephemeral loopback port, a real admin session (the sign-in
form, its cookie, its CSRF token, the settings form), and a program behind the gateway that keeps its settings through
the product's own store and setters. Nothing in a browser is edited to stand in for a rotation: the page keeps the
session it was given, and it is the gateway that forgets it.

What it shows, at a phone viewport and at a desktop one: a management-only rotation leaves the chat session alone; an
access-key rotation ends it before anything is sent; the words typed are still in the composer; neither management key
opens the chat and neither does the replaced access key; the new access key opens it again with the conversation as it
was; nothing is kept in the browser.

What it does not show: that a tab can stay signed in to /admin for long. Each rotation here is saved a few requests
after its own sign-in, because at this head the gateway counts every request of a signed-in admin page as a wrong key
and answers 429 past ten a minute (proof-admin-session-limit.py holds that reproduction).

Only ephemeral loopback sockets, generated keys (never printed), folders and browser profiles that go with the run, and a
fake engine. The viewports are those of a desktop Edge: no device and no network beyond this PC is involved.
"""
import re
import sys
import tempfile
import threading
import time
from http.server import ThreadingHTTPServer
from pathlib import Path

from playwright.sync_api import sync_playwright, expect

# a proof leaves no __pycache__ beside the tools
sys.dont_write_bytecode = True

from lan_chat_harness import Admin, Chat, Engine, Fixture, Tab, browser_args

out = Path('target/key-rotation-evidence').resolve()
out.mkdir(parents=True, exist_ok=True)
Tab.out = out
TOKEN = re.compile(r'[A-Za-z0-9_-]{43}')
CONFIRM_MANAGEMENT = '替换管理密钥？旧密钥将立即失效，所有管理会话都会结束。'
MANAGEMENT_REPLACED = '管理密钥已替换，请用新密钥重新登录。'
ACCESS_REPLACED = '访问密钥已替换，请用新密钥重新登录。'


def wait_for_the_limiter(since):
    """The gateway's wrong-key limiter counts every request of a signed-in admin page (proof-admin-session-limit.py).
    A minute has to pass before the next sign-in, or this proof would be measuring the limiter instead of a rotation."""
    left = since + 62 - time.monotonic()
    if left > 0:
        print(f'waiting {left:.0f} s: the gateway counts the admin page\'s own requests against its one-minute limit', flush=True)
        time.sleep(left)


def no_key_reached(body, keys):
    return all(key not in body for key in keys.values())


def open_chats(browser, base, k):
    """Two chat tabs, a phone viewport in Chinese and a desktop one in English, each signed in with the access key."""
    chats = [Chat(browser, base, 'chat-mobile', dict(width=360, height=780), 'zh-CN', True),
             Chat(browser, base, 'chat-desktop', dict(width=1280, height=850), 'en-US', False)]
    for c, turns in zip(chats, [('请记住，项目代号是北辰。', '我们刚才确定了什么？'), ('Remember the project name, Polaris.', 'What did we decide?')]):
        c.unlock('incorrect', works=False)
        c.unlock(k['management'], works=False)
        assert c.stored() == 0, 'a refused key left something in the browser'
        c.unlock(k['access'], works=True)
        expect(c.p.locator('#model')).to_contain_text('Qwen4')
        expect(c.notice).to_be_empty()
        for text in turns:
            c.turn(text)
        c.p.fill('#draft', '这个代号怎么写？' if c.w.ask.startswith('请') else 'How do you spell it?')
        assert all(TOKEN.fullmatch(t) for t in c.tokens), 'a session value has another shape than the gateway issues'
        c.shot('signed-in')
    assert len(Engine.requests) == 4 and not Engine.leaks
    print('Both viewports: a wrong key and the management key are refused and nothing is kept in the browser; the access key opens the chat and two turns are answered.', flush=True)
    return chats


def after_the_management_rotation(chats, admin, since, tokens):
    """The chat tabs never learn of it: no form comes back, a send goes through with the session each was given."""
    for c, token in zip(chats, tokens):
        expect(c.login).to_be_hidden()
        expect(c.notice).to_be_empty()
        draft = c.draft.input_value()
        c.turn(draft)
        assert c.tokens[-1] == token, 'the page used another session than the one it was given'
        assert Engine.requests[-1]['messages'][-1]['content'] == draft
        c.shot('after-management-rotation')
        c.draft.fill('轮换之后还在的草稿' if c.w.ask.startswith('请') else 'A draft written after the rotation.')
    reached = admin.reached()
    assert not [s for s in reached if s[3] == 429], reached
    print('Only the management key was replaced, on /admin at 1280 x 850: the page asked to confirm, sent one patch with that key alone, '
          'was answered without it, and its own session ended. Both chat tabs kept the session they were given: no form came back and a send '
          f"went through with the same session value. The admin page's own requests that reached the gateway: {admin.timeline()}.", flush=True)
    wait_for_the_limiter(since)


def after_the_access_rotation(chats, k):
    """Every chat session ended: the next send is refused before anything reaches the engine, the form is back, the words
    stay, neither management key nor the replaced key opens the chat, and the new key does with the conversation as it was."""
    for c in chats:
        draft, log = c.draft.input_value(), c.log.inner_text()
        sent = len(Engine.requests)
        assert c.send(draft) == 401, c.name
        expect(c.login).to_be_visible()
        expect(c.notice).to_contain_text(c.w.ask)
        expect(c.draft).to_have_value(draft)
        assert len(Engine.requests) == sent and c.log.inner_text() == log, 'the refused turn left the tab'
        assert c.p.evaluate('document.documentElement.scrollWidth <= innerWidth'), 'the form does not fit the viewport'
        c.shot('session-ended')
        c.unlock(k['management_2'], works=False)
        c.unlock(k['access'], works=False)
        expect(c.draft).to_have_value(draft)
        c.shot('management-and-old-key-refused')
        c.unlock(k['access_2'], works=True)
        expect(c.p.locator('#model')).to_contain_text('Qwen4')
        expect(c.notice).to_be_empty()
        expect(c.draft).to_have_value(draft)
        assert c.log.inner_text() == log and c.stored() == 0
        c.shot('recovered')
        c.turn(draft)
        # four questions in all: the two the tab opened with, the one sent after the management rotation, and this one
        users = [m['content'] for m in Engine.requests[-1]['messages'] if m['role'] == 'user']
        assert users[-1] == draft and len(users) == 4, ('the conversation or the draft was lost', c.name, len(users))
    print('Only the access key was replaced, on /admin at 360 x 780: one patch with that key alone, answered without it, its own session ended. '
          'Both viewports: the next send is refused before anything reaches the engine, the key form is back with the words still in the composer; '
          'the management key and the replaced access key are refused; the new access key opens the chat again with the conversation as it was, '
          'and the draft goes as the fourth question.', flush=True)


def run(browser, base, k):
    chats = open_chats(browser, base, k)
    tokens = [c.tokens[-1] for c in chats]

    admin = Admin(browser, base, 'admin-desktop', dict(width=1280, height=850))
    admin.sign_in(k['management'], works=True)
    assert admin.cookie_names() == ['plinth_admin'], 'the page kept something else than its session'
    assert admin.p.evaluate('localStorage.length + sessionStorage.length') == 0
    expect(admin.p.locator('#s-mgmt-key-state')).to_contain_text('已设置')
    expect(admin.p.locator('#s-access-key-state')).to_contain_text('已设置')
    admin.shot('secrets-set', 'fieldset.secrets')
    patch, body = admin.rotate('#s-mgmt-key', k['management_2'], MANAGEMENT_REPLACED)
    # a failure says which fields were named, never a value
    assert list(patch) == ['secrets'] and list(patch['secrets']) == ['management_key'], list(patch.get('secrets', {}))
    assert patch['secrets']['management_key'] == k['management_2'] and no_key_reached(body, k)
    assert admin.dialogs == [CONFIRM_MANAGEMENT], admin.dialogs
    admin.shot('management-replaced-login', '#login')
    admin.shot('management-replaced-notice', '.savebar')
    after_the_management_rotation(chats, admin, time.monotonic(), tokens)

    phone = Admin(browser, base, 'admin-mobile', dict(width=360, height=780), touch=True)
    phone.sign_in(k['management'], works=False)
    phone.sign_in(k['management_2'], works=True)
    patch, body = phone.rotate('#s-access-key', k['access_2'], ACCESS_REPLACED)
    assert list(patch) == ['secrets'] and list(patch['secrets']) == ['access_key'], list(patch.get('secrets', {}))
    assert patch['secrets']['access_key'] == k['access_2'] and no_key_reached(body, k)
    assert phone.dialogs == [], phone.dialogs
    phone.shot('access-replaced-login', '#login')
    phone.shot('access-replaced-notice', '.savebar')
    after_the_access_rotation(chats, k)
    print(f'The admin page at 360 x 780: {phone.timeline()}.', flush=True)
    wait_for_the_limiter(time.monotonic())

    # Afterwards the management key still signs in to /admin and the access key never does; the page forgets its session on request.
    phone.sign_in(k['access_2'], works=False)
    phone.sign_in(k['management_2'], works=True)
    expect(phone.p.locator('#s-access-key-state')).to_contain_text('已设置')
    expect(phone.p.locator('#s-mgmt-key-state')).to_contain_text('已设置')
    assert phone.p.evaluate('localStorage.length + sessionStorage.length') == 0
    # The secrets fieldset is taller than a phone viewport, so the picture is of the viewport with the two key rows centred
    # in it; the addresses card of the LAN section is asserted to be out of view above.
    phone.p.evaluate("() => document.querySelector('#s-access-key-state').scrollIntoView({block: 'center'})")
    card = phone.p.locator('.card[aria-labelledby=h-net]').bounding_box()
    assert card['y'] + card['height'] <= 0, 'the card with the addresses is in view'
    phone.shot('secrets-after-both')
    phone.p.click('#logout')
    expect(phone.login).to_be_visible()
    assert phone.cookie_names() == [], 'the session cookie stayed after signing out'
    assert not Engine.leaks and not any(t.errors for t in chats), (Engine.leaks, [c.errors for c in chats])
    assert not [s for s in phone.reached() + admin.reached() if s[3] == 429], phone.reached()
    print('After both rotations the management key still signs in to /admin, the access key is refused there, both keys are shown only as set, '
          'and signing out takes the session cookie away. No key or session value reached the fake engine, no page error, no 429.', flush=True)


if __name__ == '__main__':
    engine = ThreadingHTTPServer(('127.0.0.1', 0), Engine)
    threading.Thread(target=engine.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as scratch:
        fixture = Fixture(sys.argv[1], engine.server_port, Path(scratch))
        print(f'gateway fixture pid {fixture.proc.pid} on a loopback port of zero; the fake engine runs in this process on one too', flush=True)
        try:
            with sync_playwright() as pw:
                browser = pw.chromium.launch(channel='msedge', args=browser_args())
                run(browser, fixture.base, fixture.keys)
                browser.close()
        finally:
            tail = fixture.stop()
            engine.shutdown()
    summary = re.search(r'ROTATION_SUMMARY (.*)', tail)
    folders = re.search(r'ROTATION_FOLDERS removed=(\w+)', tail)
    code = re.search(r'FIXTURE_EXIT (\d+)', tail)
    # the fixture's own output (the loopback address, counts, yes-or-no) is held to the same rule as everything printed here
    assert no_key_reached(tail, fixture.keys)
    assert summary and summary.group(1).strip() == 'patches=2 management_key=1 access_key=1 refused=0 file_agrees_with_published=true', tail
    assert folders and folders.group(1) == 'true' and code and code.group(1) == '0', tail
    print('The fixture kept what it was told: two patches, one key each, the settings file agrees with what the gateway enforces, '
          'and its throw-away folders are gone.', flush=True)
    print('Key rotation end to end passed. A signed-in /admin tab that outlives its ten requests a minute is not shown here: see proof-admin-session-limit.py.', flush=True)
