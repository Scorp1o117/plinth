"""Run from the repository root with Python Playwright, Edge, and the path to cargo's lan_chat test executable.

    python crates/plinth-desktop/tools/proof-admin-session-limit.py <test executable> [seconds]

The long path of a key rotation on the gateway's own /admin page: sign in, leave the tab open and signed in while its
own polls run, then save a new access key. It is what a person does. Before 47e53de it failed at this head; after
that fix it is the acceptance of the long path.

Why it failed before: in key mode every request of a signed-in page carries the session cookie and no key.
`security::decide` counted each one as a wrong key (crates/plinth-engines/src/gateway/security.rs, its last lines), and
the gateway turned a live session into an admission only after that decision (gateway/mod.rs, the
`Decision::Unauthorized if active_session.is_some()` arms). Past ten in a minute the address was answered 429, the
page's own polls and a save alike. The session itself stayed live, and nothing was lost: the proof is closed without a
key reaching the settings. 47e53de stops the count on a management route that carries a live `/admin` session; the
thresholds and every other route are unchanged, which the Rust tests and admin_web cover.

This script is the acceptance of the long path: it prints the timeline of the page's own requests and the result of the
save, and exits 1 if any check fails. The default 40 s is the historical reproduction; a seconds value may not shorten
it below 60 s, so the acceptance run is `... <test executable> 65` (39 management reads in 65 s, then a save). Nothing
here edits the page or the gateway. One route is answered by the script: the dashboard's status read, which makes the
gateway list this PC's graphics cards (through nvidia-smi). So three of the page's four pollers reach the gateway here.
With all four live the old limit was met about fifteen seconds after the sign-in instead of about thirty: that figure is
read off the page's timers, not measured.

Only ephemeral loopback sockets, generated keys (never printed), throw-away folders and a browser profile, and a fake
engine. The viewport is that of a desktop Edge: no device and no network beyond this PC is involved.
"""
import re
import secrets
import sys
import tempfile
import threading
from http.server import ThreadingHTTPServer
from pathlib import Path

from playwright.sync_api import sync_playwright

# a proof leaves no __pycache__ beside the tools
sys.dont_write_bytecode = True

from lan_chat_harness import Admin, Engine, Fixture, Tab, browser_args

out = Path('target/admin-session-limit-evidence').resolve()
out.mkdir(parents=True, exist_ok=True)
Tab.out = out
LEFT_ALONE = 40000
if len(sys.argv) > 2:
    # The acceptance may lengthen the wait, never shorten it below a minute.
    LEFT_ALONE = max(60, int(sys.argv[2])) * 1000


def run(browser, base, k):
    """Sign in, leave the tab to its own polls for a while, then try to save a new access key. Returns what was found."""
    admin = Admin(browser, base, 'admin-desktop', dict(width=1280, height=850))
    admin.sign_in(k['management'], works=True)
    admin.p.wait_for_timeout(LEFT_ALONE)
    seen = admin.reached()
    refused = [s for s in seen if s[3] == 429]
    error = admin.p.locator('#models-error')
    found = [
        ('no request of the signed-in page is answered 429', not refused,
         f'{len(refused)} of {len(seen)} were, the first {refused[0][0]} s after the tab opened' if refused else f'none of {len(seen)} was'),
        ('the page shows no error while it is signed in', not error.is_visible(), error.inner_text() if error.is_visible() else 'no error shown'),
        ('the session is still signed in', admin.p.locator('#session-pill').is_visible(), 'the session pill is shown' if admin.p.locator('#session-pill').is_visible() else 'the sign-in form is back'),
    ]
    admin.shot('left-alone', '.card[aria-labelledby=h-models]')
    # The rotation, typed and saved the way the page offers it.
    admin.p.fill('#s-access-key', secrets.token_urlsafe(32))
    with admin.p.expect_response(lambda r: r.url.endswith('/plinth/v1/admin/settings') and r.request.method == 'POST') as saved:
        admin.p.click('#settings-save')
    status = saved.value.status
    admin.p.wait_for_timeout(500)
    save_error = admin.p.locator('#settings-error')
    found.append(('a new access key saved now goes through', status == 200, f'the gateway answered {status}'))
    found.append(('the page reports the save', not save_error.is_visible(), save_error.inner_text() if save_error.is_visible() else 'saved'))
    admin.shot('save-after-the-minute', '#settingsform .savebar')
    if save_error.is_visible():
        admin.shot('save-error-after-the-minute', '#settings-error')
    else:
        # the error card is correctly absent after a successful save, so there is nothing to photograph
        print('No error card after the save: no picture of it.', flush=True)
    print(f'The page was signed in and left alone for {LEFT_ALONE // 1000} s. Its own requests that reached the gateway, in order: {admin.timeline()}.', flush=True)
    return found


if __name__ == '__main__':
    engine = ThreadingHTTPServer(('127.0.0.1', 0), Engine)
    threading.Thread(target=engine.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as scratch:
        fixture = Fixture(sys.argv[1], engine.server_port, Path(scratch))
        print(f'gateway fixture pid {fixture.proc.pid} on a loopback port of zero; the fake engine runs in this process on one too', flush=True)
        try:
            with sync_playwright() as pw:
                browser = pw.chromium.launch(channel='msedge', args=browser_args())
                found = run(browser, fixture.base, fixture.keys)
                browser.close()
        finally:
            tail = fixture.stop()
            engine.shutdown()
    summary = re.search(r'ROTATION_SUMMARY (.*)', tail)
    assert all(key not in tail for key in fixture.keys.values()), 'the fixture printed a key'
    failed = [f for f in found if not f[1]]
    for ok, (what, passed, detail) in enumerate(found, 1):
        print(f'{"ok  " if passed else "FAIL"} {ok}. {what}: {detail}', flush=True)
    print(f'The fixture: {summary.group(1).strip() if summary else "no summary"}; its output held no key.', flush=True)
    print('The long path is broken at this head: a signed-in /admin page is locked out by the wrong-key limiter (known defect, reported).'
          if failed else 'The long path works at this head: a signed-in /admin page outlives its polls and saves a rotation.', flush=True)
    sys.exit(1 if failed else 0)
