"""Run with Python Playwright and the path to cargo's admin_web test executable.

The real /admin page, in the real Edge, signs in with the fixture's synthetic management key, stays open for a minute
of its own polling (thirty management reads, three times the failure limit), then saves a setting and rotates the
management key through the settings form and signs in again with the new key.

    python crates/plinth-desktop/tools/proof-admin-session.py <admin_web test exe> [seconds open]

Only an ephemeral loopback listener, synthetic keys and a disposable browser profile are used. No key, cookie or token
is printed: the timeline holds the phase, the time, the method, the path and the status of each management request.
"""
import collections
import re
import subprocess
import sys
import time
from pathlib import Path
from urllib.parse import urlparse

from playwright.sync_api import TimeoutError as PlaywrightTimeout
from playwright.sync_api import sync_playwright

# The fixture's own synthetic constant, read from the test file so the two cannot drift apart.
MKEY = re.search(r'const MKEY: &str = "([^"]+)"', (Path(__file__).resolve().parents[2] / 'plinth-engines/tests/admin_web.rs').read_text(encoding='utf-8')).group(1)
NEW = 'SYNTH-BROWSER-ROTATED-345-7c1e9b2a4d6f'
SECONDS = int(sys.argv[2]) if len(sys.argv) > 2 else 65
out = Path('target/admin-session-evidence').resolve()
out.mkdir(exist_ok=True, parents=True)


def on(path, method):
    return lambda resp: urlparse(resp.url).path == path and resp.request.method == method


def what_the_page_says(page, error, saved):
    """What the form shows after a save: its own "saved" mark, or its error sentence."""
    if page.is_visible(saved):
        return 'saved'
    return page.inner_text(error) if page.is_visible(error) else page.inner_text('#settings-invalid') if page.is_visible('#settings-invalid') else 'nothing'


def run(page, base):
    """Signs in, waits, saves, rotates, signs in again. Collects everything and asserts nothing, so a failure still
    prints the whole picture."""
    r = {'requests': [], 'login': None, 'save': None, 'rotate': None, 'login_again': None, 'asked_again': None}
    phase = ['before-login']
    t0 = [None]

    def noted(resp):
        try:
            path = urlparse(resp.url).path
            if path.startswith('/plinth/v1/') and t0[0] is not None:
                r['requests'].append((phase[0], round(time.monotonic() - t0[0], 1), resp.request.method, path, resp.status))
        except Exception as e:  # a listener must never break the page's own event flow
            print('listener error', e)

    page.on('response', noted)
    page.on('dialog', lambda d: d.accept())
    page.on('pageerror', lambda e: print('page error', e))
    # Times are counted from the navigation, so the page's own first reads (before the sign-in) are on the timeline too.
    t0[0] = time.monotonic()
    page.goto(base + '/admin')
    page.wait_for_selector('#logininput', state='visible')
    r['visibility'] = page.evaluate('document.visibilityState')
    page.fill('#logininput', MKEY)
    with page.expect_response(on('/plinth/v1/admin/login', 'POST')) as login:
        page.click('#loginform button[type=submit]')
    r['login'] = login.value.status
    phase[0] = 'poll'
    r['signed_in_at'] = round(time.monotonic() - t0[0], 1)
    page.wait_for_selector('#login', state='hidden')
    print(f"signed in: {r['login']} at {r['signed_in_at']}s, page {r['visibility']}", flush=True)

    def save(name):
        """Clicks the form's save button and answers the status of the settings POST, or why none was sent."""
        try:
            with page.expect_response(on('/plinth/v1/admin/settings', 'POST')) as sent:
                page.click('#settings-save', timeout=5000)
            return sent.value.status
        except PlaywrightTimeout:
            r[name + '_not_sent'] = what_the_page_says(page, '#settings-error', '#settings-saved')
            return None

    # The dashboard keeps itself current on its own timers for a minute and more.
    page.wait_for_timeout(SECONDS * 1000)
    page.screenshot(path=out / 'dashboard-after-polling.png', full_page=True)

    # A save through the form: one setting that differs from what is loaded.
    phase[0] = 'save'
    page.select_option('#s-update-mode', 'remind')
    r['save'] = save('save')
    page.wait_for_timeout(600)
    r['save_shown'] = what_the_page_says(page, '#settings-error', '#settings-saved')
    page.screenshot(path=out / 'after-save.png', full_page=True)
    print(f"save through the form: {r['save']}, the page says {r['save_shown']!r}", flush=True)

    # The rotation through the form. It ends the session the page is using, so the page asks for the new key.
    phase[0] = 'rotate'
    page.fill('#s-mgmt-key', NEW)
    r['rotate'] = save('rotate')
    page.wait_for_timeout(600)
    r['rotate_shown'] = what_the_page_says(page, '#settings-error', '#settings-saved')
    print(f"rotation through the form: {r['rotate']}, the page says {r['rotate_shown']!r}", flush=True)

    phase[0] = 'relogin'
    try:
        page.wait_for_selector('#logininput', state='visible', timeout=15000)
        r['asked_again'] = True
    except PlaywrightTimeout:
        r['asked_again'] = False
    page.screenshot(path=out / 'after-rotation.png', full_page=True)
    if r['asked_again']:
        page.fill('#logininput', NEW)
        with page.expect_response(on('/plinth/v1/admin/login', 'POST')) as again:
            page.click('#loginform button[type=submit]')
        r['login_again'] = again.value.status
        print(f"asked for the new key, signed in again: {r['login_again']}", flush=True)
        phase[0] = 'after'
        page.wait_for_selector('#login', state='hidden')
        page.wait_for_timeout(13000)
        page.screenshot(path=out / 'after-relogin.png', full_page=True)
    else:
        print('the page was not asked for the new key', flush=True)
    return r


def counted(r, name):
    return collections.Counter((m, p, s) for phase, _, m, p, s in r['requests'] if phase == name)


def lines(r):
    y = [f"page visibility: {r['visibility']}, sign-in: {r['login']} at {r['signed_in_at']}s",
         f"the page's own reads before the sign-in: {counted(r, 'before-login')}",
         f"{SECONDS}s open with the dashboard's own polling: {sum(counted(r, 'poll').values())} management requests"]
    for (m, p, s), n in sorted(counted(r, 'poll').items()):
        y.append(f"  {n:3d} x {m} {p} -> {s}")
    limited = [t - r['signed_in_at'] for phase, t, _, _, s in r['requests'] if phase == 'poll' and s == 429]
    y.append(f"  first 429 at {limited[0]}s after the sign-in" if limited else "  no 429")
    for name in ('save', 'rotate'):
        sent = r[name]
        y.append(f"{name} through the form: " + (f"{sent} ({r[name + '_shown']})" if sent else f"not sent ({r.get(name + '_not_sent')})"))
    y.append(f"asked for the new key: {r['asked_again']}, signed in again: {r['login_again']}")
    y.append("requests until the re-login: " + str(counted(r, 'relogin')))
    y.append("13s after the re-login: " + str(counted(r, 'after')))
    return y


if __name__ == '__main__':
    proc = subprocess.Popen([sys.argv[1], '--ignored', '--exact', 'browser_fixture', '--nocapture'], stdout=subprocess.PIPE, text=True)
    try:
        base = next(line.split('=', 1)[1].strip() for line in proc.stdout if 'ADMIN_FIXTURE=' in line)
        with sync_playwright() as pw:
            browser = pw.chromium.launch(channel='msedge')
            page = browser.new_page(viewport={'width': 1280, 'height': 850}, locale='en-US')
            page.set_default_timeout(8000)
            r = run(page, base)
            browser.close()
    finally:
        proc.terminate()
        proc.wait()
    polls = [s for phase, _, _, _, s in r['requests'] if phase == 'poll']
    after = [s for phase, _, _, _, s in r['requests'] if phase == 'after']
    ok = (r['login'] == 200 and polls and all(s == 200 for s in polls) and r['save'] == 200 and r['rotate'] == 200
          and r['login_again'] == 200 and after and all(s == 200 for s in after))
    report = lines(r) + ['result: PASSED' if ok else 'result: FAILED']
    (out / 'timeline.txt').write_text('\n'.join(f"{phase:8s} {t:6.1f}s {m} {p} -> {s}" for phase, t, m, p, s in r['requests']) + '\n', encoding='utf-8')
    (out / 'summary.txt').write_text('\n'.join(report) + '\n', encoding='utf-8')
    print('\n'.join(report), flush=True)
    sys.exit(0 if ok else 1)
