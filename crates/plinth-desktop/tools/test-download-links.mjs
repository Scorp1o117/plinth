// Issue #80, first stage: the prepare plan's download links. ui/js/links.js is pure (no DOM, no request): it
// turns the plan's own repo, revision and file list into the Hugging Face addresses a download would request,
// model file first and companions after it. These cases cover the plans Plinth makes — one file, a split set,
// a vision model's projector with the PLE table and tokenizer files, names with spaces or Unicode, and a plan
// that carries no repository or revision (no link, and no copy button drawn for it).
// Run: node --test tools/test-download-links.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui', 'js');
const source = readFileSync(path.join(ui, 'links.js'), 'utf8');
const { resolveUrl, planFiles, downloadLinks, linksText } = await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));
const prepare = readFileSync(path.join(ui, 'screens', 'prepare.js'), 'utf8');

const HF = 'https://huggingface.co';

test('one file: the resolve address of the plan\'s repo, revision and file', () => {
  const plan = { repo: 'Qwen/Qwen3-0.6B-GGUF', revision: 'main', file: 'Qwen3-0.6B-Q4_K_M.gguf', downloads: [{ name: 'Qwen3-0.6B-Q4_K_M.gguf', size_gb: 0.4, reuse: false }] };
  assert.equal(resolveUrl(plan.repo, plan.revision, plan.file), `${HF}/Qwen/Qwen3-0.6B-GGUF/resolve/main/Qwen3-0.6B-Q4_K_M.gguf`);
  assert.deepEqual(downloadLinks(plan), [`${HF}/Qwen/Qwen3-0.6B-GGUF/resolve/main/Qwen3-0.6B-Q4_K_M.gguf`]);
});

test('a split model: the model file first, its shards in part order whatever order the plan listed them in', () => {
  const plan = {
    repo: 'owner/big-GGUF', revision: 'main', file: 'big-00001-of-00003.gguf',
    downloads: [{ name: 'big-00003-of-00003.gguf' }, { name: 'big-00001-of-00003.gguf' }, { name: 'big-00002-of-00003.gguf' }],
  };
  assert.deepEqual(planFiles(plan), ['big-00001-of-00003.gguf', 'big-00002-of-00003.gguf', 'big-00003-of-00003.gguf']);
  assert.deepEqual(downloadLinks(plan).map((u) => u.split('/').pop()), ['big-00001-of-00003.gguf', 'big-00002-of-00003.gguf', 'big-00003-of-00003.gguf']);
});

test('companions follow the model: the projector, the PLE table and the tokenizer files keep the plan\'s order', () => {
  const plan = {
    repo: 'owner/vision-GGUF', revision: 'main', file: 'vision-Q4_K_M.gguf',
    downloads: [
      { name: 'vision-Q4_K_M.gguf', reuse: false },
      { name: 'mmproj-vision-f16.gguf', reuse: false },
      { name: 'vision-per-layer-token-embd.gguf', reuse: false },
      { name: 'tokenizer/tokenizer.json', reuse: false },
      { name: 'tokenizer/vocab.json', reuse: false },
    ],
  };
  const names = planFiles(plan);
  assert.equal(names[0], 'vision-Q4_K_M.gguf');
  assert.deepEqual(names.slice(1), ['mmproj-vision-f16.gguf', 'vision-per-layer-token-embd.gguf', 'tokenizer/tokenizer.json', 'tokenizer/vocab.json']);
  const links = downloadLinks(plan);
  assert.equal(links.length, 5, 'every file of the plan is linked, none invented');
  assert.ok(links.every((u) => u.startsWith(`${HF}/owner/vision-GGUF/resolve/main/`)));
  assert.ok(links.includes(`${HF}/owner/vision-GGUF/resolve/main/tokenizer/vocab.json`), 'a subfolder stays a path, not one encoded segment');
});

test('spaces, Unicode and a ref revision are encoded per path segment', () => {
  assert.equal(
    resolveUrl('Qwen/Qwen3 0.6B', 'refs/pr/1', '子目录/model #1.gguf'),
    `${HF}/Qwen/Qwen3%200.6B/resolve/refs%2Fpr%2F1/%E5%AD%90%E7%9B%AE%E5%BD%95/model%20%231.gguf`,
  );
  assert.equal(resolveUrl('  o/r  ', '  main ', '  a b.gguf  '), `${HF}/o/r/resolve/main/a%20b.gguf`, 'surrounding spaces are trimmed, not encoded');
});

test('a plan with no repository or no revision gets no link, and the prepare page draws no button for it', () => {
  const file = { name: 'm.gguf' };
  for (const plan of [
    { revision: 'main', file: 'm.gguf', downloads: [file] },
    { repo: '', revision: 'main', file: 'm.gguf', downloads: [file] },
    { repo: 'o/r', revision: '', file: 'm.gguf', downloads: [file] },
    { repo: 'o/r', file: 'm.gguf', downloads: [file] },
    { repo: 'local/imported-model', revision: 'imported', file: 'm.gguf', downloads: [file] },
  ]) {
    assert.deepEqual(downloadLinks(plan), []);
    assert.equal(linksText(downloadLinks(plan)), '');
  }
  assert.equal(resolveUrl('o/r', 'main', ''), null);
  assert.equal(resolveUrl(null, null, null), null);
  // The button exists only where links do: the page asks links.js, then draws it only for a non-empty list.
  assert.match(prepare, /const links = downloadLinks\(plan\);/, 'planHtml resolves the plan\'s links');
  assert.match(prepare, /\$\{links\.length \? `<div class="chips"><button[^`]*data-action="prep-copy-links"/, 'the copy button is drawn only when there are links');
  assert.match(prepare, /linksText\(downloadLinks\(P\.plan\)\)/, 'the action copies the same links, built the same way');
});

test('the clipboard text is one address per line: model file first, no blanks and no repeats', () => {
  const plan = { repo: 'o/r', revision: 'main', file: 'a.gguf', downloads: [{ name: 'a.gguf' }, { name: 'mmproj.gguf' }, { name: 'a.gguf' }] };
  const links = downloadLinks(plan);
  assert.equal(linksText(links), `${HF}/o/r/resolve/main/a.gguf\n${HF}/o/r/resolve/main/mmproj.gguf`);
  assert.equal(linksText([...links, '', '  ', links[0], null, 42]), `${HF}/o/r/resolve/main/a.gguf\n${HF}/o/r/resolve/main/mmproj.gguf`);
  assert.equal(linksText([]), '');
  assert.equal(linksText(null), '');
  assert.equal(linksText(['  ' + links[0] + '  ']), links[0], 'trimmed, never copied with stray spaces');
});

const { modelscopeResolveUrl, planSource, planFirstSource, huggingFaceLinks, planFileSource } = await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));

test('modelscope second stage: a ModelScope-first plan copies ModelScope addresses, model file first', () => {
  const plan = {
    repo: 'Qwen/Qwen3-0.6B-GGUF', revision: 'main', file: 'Qwen3-0.6B-Q4_K_M.gguf', source_order: 'modelscope_first',
    source_plan: [{ kind: 'modelscope', endpoint: 'https://modelscope.cn' }, { kind: 'huggingface', endpoint: 'https://huggingface.co' }],
    downloads: [{ name: 'Qwen3-0.6B-Q4_K_M.gguf' }, { name: 'tokenizer.json' }],
  };
  assert.equal(planSource(plan), 'modelscope');
  assert.deepEqual(planFirstSource(plan), { kind: 'modelscope', endpoint: 'https://modelscope.cn' });
  assert.deepEqual(downloadLinks(plan), [
    'https://modelscope.cn/models/Qwen/Qwen3-0.6B-GGUF/resolve/main/Qwen3-0.6B-Q4_K_M.gguf',
    'https://modelscope.cn/models/Qwen/Qwen3-0.6B-GGUF/resolve/main/tokenizer.json',
  ]);
  // The Hugging Face fallback stays copyable beside it.
  assert.deepEqual(huggingFaceLinks(plan), [
    `${HF}/Qwen/Qwen3-0.6B-GGUF/resolve/main/Qwen3-0.6B-Q4_K_M.gguf`,
    `${HF}/Qwen/Qwen3-0.6B-GGUF/resolve/main/tokenizer.json`,
  ]);
  assert.equal(
    modelscopeResolveUrl('Qwen/Qwen3 0.6B', 'main', '子目录/model #1.gguf'),
    'https://modelscope.cn/models/Qwen/Qwen3%200.6B/resolve/main/%E5%AD%90%E7%9B%AE%E5%BD%95/model%20%231.gguf',
  );
});

test('modelscope second stage: the default and native-pack plans never yield a ModelScope link', () => {
  const base = { repo: 'o/r', revision: 'main', file: 'm.gguf', downloads: [{ name: 'm.gguf' }] };
  for (const plan of [
    base,
    { ...base, source_order: 'huggingface_only', source_plan: [{ kind: 'huggingface', endpoint: 'https://huggingface.co' }] },
    { ...base, source_order: 'huggingface_first', source_plan: [{ kind: 'huggingface', endpoint: 'https://huggingface.co' }, { kind: 'modelscope', endpoint: 'https://modelscope.cn' }] },
    { ...base, source_order: 'huggingface_only', source_plan: [] },
  ]) {
    assert.equal(planSource(plan), 'huggingface');
    assert.ok(downloadLinks(plan).every((u) => u.startsWith(`${HF}/o/r/resolve/main/`)), JSON.stringify(downloadLinks(plan)));
  }
  // ModelScope-only yields ModelScope links (the chosen source, honestly).
  const msOnly = { ...base, source_order: 'modelscope_only', source_plan: [{ kind: 'modelscope', endpoint: 'https://modelscope.cn' }] };
  assert.equal(planSource(msOnly), 'modelscope');
  assert.equal(downloadLinks(msOnly)[0], 'https://modelscope.cn/models/o/r/resolve/main/m.gguf');
  // A plan that claims ModelScope first but offers no ModelScope base never invents one.
  const noBase = { ...base, source_order: 'modelscope_first', source_plan: [{ kind: 'huggingface', endpoint: 'https://huggingface.co' }] };
  assert.equal(planSource(noBase), 'huggingface');
  assert.equal(downloadLinks(noBase)[0], `${HF}/o/r/resolve/main/m.gguf`);
  // A local plan still yields nothing on either source.
  assert.deepEqual(downloadLinks({ ...msOnly, repo: 'local/x' }), []);
  assert.equal(modelscopeResolveUrl('o/r', 'main', ''), null);
  assert.equal(modelscopeResolveUrl('', 'main', 'm.gguf'), null);
});

test('per-file sources: each file is linked on the registry the plan chose for it, fallback included', () => {
  const plan = {
    repo: 'o/r', revision: 'abc123', file: 'm-Q4_K_M.gguf', source_order: 'modelscope_first',
    source_plan: [{ kind: 'modelscope', endpoint: 'https://modelscope.cn' }, { kind: 'huggingface', endpoint: 'https://huggingface.co' }],
    downloads: [
      { name: 'm-Q4_K_M.gguf', source: 'modelscope', source_endpoint: 'https://modelscope.cn', identity: 'huggingface' },
      { name: 'config.json', source: 'huggingface', source_endpoint: 'https://huggingface.co', fallback: { from: 'modelscope', to: 'huggingface', reason: 'authority_has_no_digest' } },
    ],
  };
  assert.equal(planFileSource(plan, 'm-Q4_K_M.gguf'), 'modelscope');
  assert.equal(planFileSource(plan, 'config.json'), 'huggingface');
  assert.deepEqual(downloadLinks(plan), [
    'https://modelscope.cn/models/o/r/resolve/abc123/m-Q4_K_M.gguf',
    `${HF}/o/r/resolve/abc123/config.json`,
  ]);
});

test('a locked HF plan names its own endpoint and keeps every shard at the same commit', () => {
  const pin = 'a'.repeat(40);
  const files = ['m-00002-of-00002.gguf', 'm-00001-of-00002.gguf'];
  const plan = { repo: 'o/r', file: files[1], source_locked: true, source_authority: 'huggingface',
    source_authority_endpoint: HF, source_plan: [{ kind: 'modelscope', endpoint: 'https://modelscope.cn' }],
    revision: pin, downloads: files.map(name => ({ name })) };
  assert.equal(planFirstSource(plan).endpoint, HF);
  const expected = files.reverse().map(name => HF + '/o/r/resolve/' + pin + '/' + name);
  assert.deepEqual(downloadLinks(plan), expected);
  assert.deepEqual(downloadLinks({ ...plan, revision: null, smart_source_commit: pin }), expected);
});
