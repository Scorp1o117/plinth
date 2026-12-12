import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
globalThis.window = { addEventListener() {} };
globalThis.document = { addEventListener() {}, documentElement: {} };
const { setCatalogs, setLanguage, t } = await import('../ui/js/i18n.js');
const { comparison, targetEngineFor } = await import('../ui/js/lastgood.js');

for (const lang of ['en', 'zh-CN']) {
  setCatalogs({ [lang]: JSON.parse(readFileSync(new URL('../ui/i18n/' + lang + '.json', import.meta.url))) });
  test(lang + ' shows zero, false and unavailable fields, omits unchanged values and unlisted data', () => {
    setLanguage(lang);
    const html = comparison({
      ready_ms: 172800000, current: { gpu_layers: 12, flash_attn: true, batch: 512 },
      saved: { gpu_layers: 0, flash_attn: false, batch: 512, extra_args: ['private'], command: 'private' },
    });
    assert.ok(html.includes('>0<') && html.includes(t('tuning.off')));
    assert.ok(html.includes(t('tuning.context_length')));
    assert.ok(!html.includes('512') && !html.includes('private'));
    assert.equal(comparison({ status: 'damaged' }), '');
  });
}
test('escapes text in a changed field', () => {
  const html = comparison({ ready_ms: 0, current: {}, saved: { cache_type: '<script>' } });
  assert.ok(html.includes('&lt;script&gt;') && !html.includes('<script>'));
});

test('CPU expert placement is readable and unchanged layer counts are omitted', () => {
  const preview = (current, saved) => comparison({ ready_ms: 0, current: { cpu_experts: current }, saved: { cpu_experts: saved } });
  assert.ok(preview('none', 'all').includes(t('lastGood.all')));
  assert.ok(preview('all', { first: 7 }).includes('7'));
  assert.ok(!preview({ first: 7 }, { first: 7 }).includes('<table>'));
});

test('imported native packs use their own engine for preview and switch', () => {
  const row = { repo: 'local/mixed' };
  const current = { repo: row.repo, engine: 'llama_cpp' };
  assert.equal(targetEngineFor(row, 'q.STRATA', current), 'strata');
  assert.equal(targetEngineFor(row, 'q.basalt', current), 'basalt');
  assert.equal(targetEngineFor(row, 'q.gguf', current), 'llama_cpp');
});
