"""Run from the repo root with a fresh custom-protocol,mock-backend debug build."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
from playwright.sync_api import sync_playwright, expect

out = Path('target/lan-chat-evidence').resolve()
out.mkdir(parents=True, exist_ok=True)
with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as folder, sync_playwright() as pw:
    root = Path(folder)
    (root / 'instance.json').write_text(json.dumps(dict(
        state='running', repo='fixture/test', name='Polaris (fixture)', file='test.gguf',
        engine='llama_cpp', ctx=1536, tok_s_hint=900)))
    env = dict(os.environ, PLINTH_DATA_DIR=folder, PLINTH_LOCK_DIR=str(root / 'locks'),
               WEBVIEW2_USER_DATA_FOLDER=str(root / 'webview'),
               WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS='--remote-debugging-port=0 --disable-gpu')
    app = subprocess.Popen(['target/debug/plinth-desktop.exe'], env=env)
    try:
        for _ in range(100):
            port = next(root.rglob('DevToolsActivePort'), None)
            if port and port.stat().st_size:
                break
            time.sleep(.2)
        browser = pw.chromium.connect_over_cdp('http://127.0.0.1:' + port.read_text().splitlines()[0])
        ctx = browser.contexts[0]
        p = ctx.pages[0] if ctx.pages else ctx.wait_for_event('page')
        p.set_viewport_size(dict(width=1280, height=950))
        p.set_default_timeout(9000)
        p.wait_for_load_state()
        p.wait_for_timeout(2000)
        p.evaluate("async () => (await import('./js/main.js')).changeLanguage('en')")
        skip = p.locator('#onb [data-action=onb-skip]')
        if skip.is_visible():
            skip.click()
        p.evaluate("location.hash = '#/chat'")
        p.wait_for_selector('#chat-in')
        p.evaluate("""async () => {
          const {S} = await import('./js/store.js');
          const chat = await import('./js/screens/chat.js');
          S.chat.messages = ['Remember Polaris.', 'OK.', 'Name?', 'Polaris.'].map((content,n) =>
            ({content, role:n%2?'assistant':'user', done:true, stats:n===3?{total_tokens:1528}:null}));
          chat.render();
        }""")
        p.fill('#chat-in', 'Remember this draft.')
        space = p.locator('#chat-space')
        expect(space).to_contain_text('1528 / 1536')
        p.set_input_files('#chat-file', dict(name='draft.txt', mimeType='text/plain', buffer=b'x'*2048))
        action = p.locator('[data-action=chat-compact]')
        expect(action).to_be_disabled()
        expect(space).to_contain_text('Pending attachments')
        p.evaluate("async () => (await import('./js/screens/chat.js')).summarize()")
        expect(p.locator('.attach-chip')).to_contain_text('draft.txt')
        expect(p.locator('#chat-in')).to_have_value('Remember this draft.')
        action.scroll_into_view_if_needed()
        p.wait_for_timeout(350)
        p.screenshot(path=out/'native-pending.png')
        p.click('.attach-remove')
        expect(action).to_be_enabled()
        action.click()
        expect(space).to_contain_text('≈')
        expect(p.locator('#chat-list')).to_contain_text('1528')
        expect(p.locator('#chat-in')).to_have_value('Remember this draft.')
        print('Native Tauri mock summary', space.inner_text())
        space.scroll_into_view_if_needed()
        p.wait_for_timeout(350)
        p.screenshot(path=out/'native-summary.png')
        browser.close()
    finally:
        app.terminate()
        app.wait()
