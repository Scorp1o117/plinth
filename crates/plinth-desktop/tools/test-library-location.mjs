// Issue #289: the prepare page's location list used to build every option as mount + "Plinth". On
// Unix the only volume is mounted at /, so the option was /Plinth - the filesystem root, which a
// normal user cannot write; choosing it produced the reported "no permission" message. The backend now
// sends the folder it proposes on each disk (volumes[].library: D:\Plinth on Windows, the person's
// ~/Plinth on Unix), and the list must use it instead of gluing the name onto the mount.
// Run: node --test tools/test-library-location.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const prepare = readFileSync(path.join(here, '..', 'ui', 'js', 'screens', 'prepare.js'), 'utf8');

// The function is pure apart from the catalog, the store and three formatters; the stubs below make the
// HTML it returns readable in the assertions (and the real `esc` keeps the escaping under test).
const start = prepare.indexOf('export function volumeOptions(sel) {');
const end = prepare.indexOf('\n}', start) + 2;
const fn = prepare.slice(start, end).replace(/\r\n/g, '\n').replace('export function', 'function');
const moduleSrc = [
  "const esc = (s) => String(s ?? '').replace(/[&<>\"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '\"': '&quot;', \"'\": '&#39;' })[c]);",
  'const th = (k, p) => (k === "prepare.library_free" ? `${p.path} · ${p.free_gb} free (${p.media})` : k === "prepare.library_free_unknown" ? `unknown-free:${p.path} (${p.media})` : `${k}:${p.sel}`);',
  'const raw = (v) => String(v);',
  'const fmtGb = (n) => `${n} GB`;',
  'const mediaLabel = (m) => `media:${m}`;',
  fn,
  'export { volumeOptions };',
].join('\n');
const { volumeOptions } = await import('data:text/javascript;base64,' + Buffer.from(moduleSrc).toString('base64'));

const volumes = (...v) => (globalThis.S = { hw: { volumes: v } });
const BS = '\\';
const WIN = 'D:' + BS + 'Plinth';
const DRIVE = 'D:' + BS;

test('a Linux root volume proposes the person\'s folder, never the filesystem root', () => {
  volumes({ mount: '/', free_gb: 100, library_free_gb: 100, media: 'unknown', library: '/home/someone/Plinth' });
  const html = volumeOptions('/home/someone/Plinth');
  assert.ok(html.includes('<option value="/home/someone/Plinth" selected>'), html);
  assert.ok(!html.includes('value="/Plinth"'), 'no /Plinth option, which only root can write: ' + html);
  assert.ok(html.includes('/home/someone/Plinth · 100 GB free (media:unknown)'), html);
});

test('the proposed folder shows its own free space, not the volume it happens to sit on', () => {
  // The measured numbers of the WSL run for issue #289: HOME on /dev/shm, root volume 990.8 GB free,
  // the proposed ~/Plinth on the tmpfs 52.7 GB free. The list must show the plan's figure.
  volumes({ mount: '/', free_gb: 990.814953472, library_free_gb: 52.737667072, media: 'unknown', library: '/dev/shm/plinth289-home/Plinth' });
  const html = volumeOptions('/dev/shm/plinth289-home/Plinth');
  assert.ok(html.includes('/dev/shm/plinth289-home/Plinth · 52.737667072 GB free'), html);
  assert.ok(!html.includes('990.814953472'), 'the root volume figure is not borrowed for the folder: ' + html);
});

test('a folder whose free space cannot be read says so and borrows no volume figure', () => {
  volumes({ mount: '/', free_gb: 100, library_free_gb: null, media: 'unknown', library: '/home/someone/Plinth' });
  const html = volumeOptions('/home/someone/Plinth');
  assert.ok(html.includes('unknown-free:/home/someone/Plinth (media:unknown)'), html);
  assert.ok(!html.includes('100 GB free'), 'no made-up figure: ' + html);
});

test('a Windows drive proposes the folder the backend names, as one folder', () => {
  volumes({ mount: DRIVE, free_gb: 250, library_free_gb: 250, media: 'hdd', library: WIN });
  const html = volumeOptions(WIN);
  assert.ok(html.includes('<option value="' + WIN + '" selected>'), html);
  assert.ok(!html.includes('prepare.current_location'), 'the proposal and the chosen folder are one row: ' + html);
});

test('a library chosen earlier stays in the list beside the proposal', () => {
  volumes({ mount: '/', free_gb: 100, library_free_gb: 52, media: 'unknown', library: '/home/someone/Plinth' });
  const html = volumeOptions('/srv/models');
  assert.ok(html.includes('<option value="/srv/models" selected>prepare.current_location:/srv/models</option>'), html);
  assert.ok(html.includes('<option value="/home/someone/Plinth">'), html);
});

test('a disk with no proposal adds no option, and nothing is invented', () => {
  volumes({ mount: '/', free_gb: 1, media: 'unknown', library: null });
  assert.equal(volumeOptions(''), '');
  const html = volumeOptions('/srv/models');
  assert.ok(!html.includes('Plinth'), 'only the chosen folder, no made-up one: ' + html);
});

test('the proposal is escaped like every path on the page', () => {
  volumes({ mount: '/', free_gb: 10, library_free_gb: 10, media: 'ssd', library: '/home/a&b/Plinth' });
  assert.ok(volumeOptions('').includes('value="/home/a&amp;b/Plinth"'), volumeOptions(''));
});

test('a persisted /Plinth stays current and a writable proposal is still offered', () => {
  volumes({ mount: '/', free_gb: 100, library_free_gb: 52, media: 'unknown', library: '/home/someone/Plinth' });
  const html = volumeOptions('/Plinth');
  assert.ok(html.includes('<option value="/Plinth" selected>prepare.current_location:/Plinth</option>'), html);
  assert.ok(html.includes('<option value="/home/someone/Plinth">'), 'the person can choose the writable folder: ' + html);
});

// The other half of the location list: saving another folder. The handler must take the saved settings as the page's
// copy, the way every other settings handler does (`S.settings = await api.setSettings(...)`). The storage card
// (Models > Downloaded) and the cross-library checks read `S.settings.library_root`, so a copy left on the folder the
// page had before disagreed with the backend, the list, the plan and the run request (issue #289's observation).
const onStart = prepare.indexOf('export async function onChange(e) {');
const onEnd = prepare.indexOf('\n}', onStart) + 2;
const onSrc = prepare.slice(onStart, onEnd).replace(/\r\n/g, '\n').replace('export async function', 'async function');
const held = JSON.stringify('I:' + BS + 'Plinth'); // the folder the page and the settings had before
const onModule = 'data:text/javascript;base64,' + Buffer.from([
  'const P = { root: null };',
  'const state = { renders: 0, patches: [], invalidations: 0 };',
  'const render = () => { state.renders += 1; };',
  'const invalidateInstancesScope = () => { state.invalidations += 1; };',
  // The folder the page and the settings had before, and the roots the storage card reads the rows against.
  `const S = { settings: { library_root: ${held}, library_roots_info: [{ path: ${held}, active: true }], theme: 'system' } };`,
  'const api = { setSettings: async (patch) => { state.patches.push(patch); return { ...S.settings, library_root: patch.library_root, library_roots_info: [{ path: patch.library_root, active: true }] }; } };',
  'const setCurrent = async () => {};',
  'const toast = (message, kind) => { state.failure = [message, kind]; };',
  onSrc,
  'export { P, S, state, onChange, api };',
].join('\n')).toString('base64');

test('choosing another folder saves it and makes the saved answer the page\'s copy of the settings', async () => {
  const m = await import(onModule);
  const chosen = 'E:' + BS + 'Plinth';
  await m.onChange({ target: { id: 'loc', value: chosen } });
  assert.equal(m.P.root, chosen, 'the plan and the list read the chosen folder');
  assert.deepEqual(m.state.patches, [{ library_root: chosen }], 'the patch is the folder, nothing else');
  assert.equal(m.S.settings.library_root, chosen, 'the page\'s copy names the folder the backend saved');
  assert.ok(Array.isArray(m.S.settings.library_roots_info) && m.S.settings.library_roots_info.some((r) => r.active && r.path === chosen),
    'the roots the storage card reads are still there, with the saved folder active: ' + JSON.stringify(m.S.settings.library_roots_info));
  assert.equal(m.state.renders, 1, 'the page is drawn once for the change');
  assert.equal(m.state.invalidations, 1, 'the old library scope is invalidated for the new folder');
});

test('choosing an engine still saves nothing itself and leaves the location alone', async () => {
  const m = await import(onModule + '#engine');
  const before = m.S.settings.library_root;
  await m.onChange({ target: { id: 'eng', value: 'strata' } });
  assert.equal(m.S.settings.library_root, before, 'an engine change is not a location change');
  assert.deepEqual(m.state.patches, [], 'nothing was saved by this handler');
  assert.equal(m.state.invalidations, 0, 'an engine change does not invalidate the library scope');
});

test('a refused library change cannot leak into a later Prepare plan', async () => {
  const m = await import(onModule + '#busy');
  const before = m.S.settings.library_root;
  const target = { id: 'loc', value: '/another/library' };
  let refuse;
  m.api.setSettings = () => new Promise((_, reject) => { refuse = reject; });
  const saving = m.onChange({ target });
  const during = m.P.root || m.S.settings.library_root;
  refuse(new Error('Stop the running model first'));
  await saving;
  assert.equal(during, before);
  assert.equal(m.P.root || m.S.settings.library_root, before);
  assert.equal(m.S.settings.library_root, before);
  assert.equal(target.value, before);
  assert.deepEqual(m.state.failure, ['Stop the running model first', 'error']);
  assert.equal(m.state.invalidations, 0, 'a refused location change leaves the current scope intact');
});
