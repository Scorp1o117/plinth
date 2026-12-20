// Browser regression. Serve ui/ at the root with this file as /probe.mjs in place of
// index.html's main.js script. Only IPC is simulated. Failures reject the module.
const assert = (ok, label) => { if (!ok) throw new Error(label); };
const calls = [];
let finish;
window.__TAURI__ = {
  event: { listen: () => new Promise(() => {}) }, // keep boot from overwriting the fixture
  core: { invoke(cmd, args) {
    if (/^instance_/.test(cmd)) calls.push([cmd, args.req]);
    return new Promise((resolve, reject) => {
      if (cmd === 'instance_retry_stop') finish = (error) => error ? reject(JSON.stringify(error)) : resolve();
    });
  } },
};
await import('./js/main.js'); // install the actual delegated click handler
const { S } = await import('./js/store.js');
const ws = await import('./js/screens/workspace.js');
const { loadCatalogs, resolve } = await import('./js/i18n.js');
await loadCatalogs();
const root = document.querySelector('[data-view=workspace]');
root.hidden = false;
S.settings = {};
S.hw = { gpus: [] };
const model = { repo: 'local/fixture', file: 'fixture.gguf', engine: 'polystrata', name: 'fixture' };
const failure = (id) => ({ ...model, state: 'error', stop_retry: id,
  message: { code: 'stop_failed', params: { detail: 'pending <cleanup> ' + id } } });
const draw = (page) => { S.instance = page; ws.render(); return root.querySelector('#slab-main'); };
const tick = () => new Promise((resolve) => setTimeout(resolve, 0));
for (const [lang, label] of [['en', 'Retry stop'], ['zh-CN', '重试停止']]) {
  resolve(lang, lang);
  S.current = lang === 'en' ? model : null;
  calls.length = 0;
  const button = draw(failure('41'));
  assert(button.textContent.trim() === label && button.getClientRects().length, lang + ' visible retry');
  assert(root.textContent.includes('pending <cleanup> 41') && !root.querySelector('cleanup'), 'escaped detail');
  button.click();
  button.click();
  draw(failure('41')).click(); // a redraw must not unlock an in-flight action
  assert(JSON.stringify(calls) === '[["instance_retry_stop","41"]]', 'one bound retry');
  const second = failure('42');
  finish(second.message);
  await tick();
  const again = draw(second);
  assert(root.textContent.includes('pending <cleanup> 42'), 'updated error');
  S.instance = { ...model, state: 'running' };
  again.click();
  assert(calls.length === 1, 'stale rendered action');
  draw(second).click();
  assert(calls.length === 2 && calls[1][0] === 'instance_retry_stop' && calls[1][1] === '42', 'fresh retry');
  for (const page of [{ ...second, state: 'stopping' }, { ...second, message: { code: 'start_failed' } },
                      failure(null), { state: 'stopped' }]) {
    draw(page);
    assert(!root.querySelector('[data-action="ws-retry-stop"]'), 'no retry outside an owned failure');
  }
  finish();
  await tick();
  draw({ ...model, state: 'running' });
  root.querySelector('#ws-stop').click();
  const confirm = document.querySelector('#dlg-confirm');
  assert(confirm.open && calls.length === 2, 'ordinary Stop still requires confirmation');
  const closed = new Promise((resolve) => confirm.addEventListener('close', resolve, { once: true }));
  document.querySelector('#dc-ok').click();
  await closed;
  await tick();
  assert(calls.length === 3 && calls[2][0] === 'instance_stop', 'ordinary Stop stays independent');
}
console.log('Stop retry passed in English and Chinese');
