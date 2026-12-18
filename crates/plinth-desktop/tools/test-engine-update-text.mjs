// Render the engine update cards' localized tokenizer explanation, without starting an engine.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { setCatalogs, setLanguage, t } from '../ui/js/i18n.js';

test('PolyStrata tokenizer notes explain when a rebuild can run and distinguish verified sizes (#351)', () => {
  const key = 'engupd.derived.small_rebuild';
  for (const [lang, restart, prepare, api, estimate] of [
    ['en', 'If the update restarts a running model', 'open Prepare', 'API requests do not rebuild', 'verified files'],
    ['zh-CN', '如果更新时重启了正在运行的模型', '先到“准备”页', 'API 请求不会触发重建', '已验证的文件集'],
  ]) {
    const catalog = JSON.parse(readFileSync(new URL('../ui/i18n/' + lang + '.json', import.meta.url), 'utf8'));
    setCatalogs({ [lang]: catalog });
    setLanguage(lang);
    const text = t(key, { size: '14 MB' });
    for (const part of [restart, prepare, api, estimate, '14 MB']) assert.ok(text.includes(part), text);
    assert.doesNotMatch(text, /at the next start|下次启动/);
    const noSize = t(key, { size: '' });
    assert.ok(noSize.includes(prepare), noSize);
    assert.ok(!noSize.includes(estimate), noSize);
  }
});
