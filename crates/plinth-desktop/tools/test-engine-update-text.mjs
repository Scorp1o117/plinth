// Render the engine update cards' localized tokenizer explanation, without starting an engine.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { setCatalogs, setLanguage, t } from '../ui/js/i18n.js';

test('PolyStrata tokenizer notes stay conditional, keep rebuild paths and distinguish verified sizes (#523/#351)', () => {
  const key = 'engupd.derived.small_rebuild';
  const source = readFileSync(new URL('../ui/js/engupd.js', import.meta.url), 'utf8');
  assert.ok(source.split('engupd.derived.${').length - 1 >= 2, 'both the update card and the update result render the shared key');
  for (const [lang, conditional, restart, prepare, cli, api, estimate] of [
    [
      'en',
      ['may need a new tokenizer for some models', "that model's preparation status", 'already prepared', 'no need to rebuild it'],
      'If the update restarts a running model',
      'open Prepare',
      'plinth engine prepare',
      'API requests do not rebuild',
      'verified files',
    ],
    [
      'zh-CN',
      ['部分模型可能需要重新生成分词器', '该模型的准备状态', '已经准备好', '无需重复'],
      '如果更新时重启了正在运行的模型',
      '先到“准备”页',
      'plinth engine prepare',
      'API 请求不会触发重建',
      '已验证的文件集',
    ],
  ]) {
    const catalog = JSON.parse(readFileSync(new URL('../ui/i18n/' + lang + '.json', import.meta.url), 'utf8'));
    setCatalogs({ [lang]: catalog });
    setLanguage(lang);
    const text = t(key, { size: '14 MB' });
    for (const part of [...conditional, restart, prepare, cli, api, estimate, '14 MB']) assert.ok(text.includes(part), text);
    assert.doesNotMatch(text, /at the next start|下次启动/);
    const noSize = t(key, { size: '' });
    for (const part of [...conditional, restart, prepare, cli, api]) assert.ok(noSize.includes(part), noSize);
    assert.ok(!noSize.includes(estimate), noSize);
    assert.ok(!noSize.includes('14 MB'), noSize);
  }
});
