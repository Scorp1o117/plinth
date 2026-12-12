import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { autoOpen, nextStep, pageStep, replied, resumeStep, steps, topics, topicStep } from '../ui/js/tutorial.js';
import { parse, TABS, TITLES } from '../ui/js/routes.js';

const empty = { library: [], instance: { state: 'stopped' } };
test('only a fresh profile opens the guide automatically', () => {
  assert.ok(autoOpen({ onboarding: { done: false, step: 0, choices: {} } }));
  for (const onboarding of [{ step: 2 }, { done: true }, { skipped: true }, { dont_show: true }, { dontShow: true },
    { guide: 'chat' }, { choices: { model: { repo: 'a' } } }]) assert.equal(autoOpen({ onboarding }), false);
  assert.equal(autoOpen({ network_first_run: { checked_at: 1 } }), false);
});

test('library versions, active transfers, failures and running services are different targets', () => {
  const library = [{ repo: 'a', revision: '1' }, { repo: 'a', revision: '2' }];
  const state = { ...empty, library };
  assert.equal(nextStep(empty), 'find');
  assert.equal(nextStep(state), 'library');
  assert.equal(nextStep({ ...state, libraryIndexing: true }), 'indexing');
  assert.equal(nextStep({ ...state, run: { task_id: 1 } }), 'progress');
  assert.equal(nextStep({ ...state, run: { error: {} } }), 'failed');
  assert.equal(nextStep({ ...state, instance: { state: 'running' } }), 'chat');
  for (const name of ['library', 'paramPick']) assert.match(steps[name][1], /^\[data-lib-id\]/);
});

test('a completed request with answer text is required', () => {
  const answer = { role: 'assistant', requestId: 'ok', done: true, content: 'hello' };
  const chat = { id: 'ok', messages: [answer] };
  assert.ok(replied(chat));
  assert.ok(!replied(chat, answer));
  for (const patch of [{ failed: true }, { cancelled: true }, { done: false }, { role: 'user' },
    { content: ' ', thinking: '...' }, { requestId: 'old' }]) {
    assert.ok(!replied({ ...chat, messages: [{ ...answer, ...patch }] }));
  }
});

test('every route and replay topic resolves to a translated guide and a real route', () => {
  assert.equal(Object.keys(topics).length, 7);
  for (const view of Object.keys(TITLES)) {
    for (const [tab] of TABS[view] || [['']]) assert.ok(steps[pageStep(parse('#/' + view + '/' + tab), empty)]);
  }
  for (const url of ['#/models/params/file', '#/prepare/config']) assert.equal(pageStep(parse(url), empty), 'preset');
  for (const topic of Object.keys(topics)) assert.ok(steps[topicStep(topic, empty)]);
  for (const [id, [path]] of Object.entries(steps)) if (path) {
    const r = parse('#/' + path);
    assert.equal(r.view, path.split('/')[0], id);
    assert.equal(r.tab, path.split('/')[1], id);
  }
  for (const lang of ['zh-CN', 'en']) {
    const copy = JSON.parse(readFileSync(new URL('../ui/i18n/' + lang + '.json', import.meta.url)));
    for (const topic of Object.keys(topics)) assert.ok(copy['guide.topic.' + topic]);
    for (const id of [...Object.keys(steps), 'done']) {
      for (const field of ['title', 'body']) assert.ok(copy['guide.' + id + '.' + field], id);
    }
  }
});

test('a desktop service is separate from an alias and another version of the same model', () => {
  const local = { ...empty, instance: { state: 'running' }, library: [{ repo: 'a', revision: 'other' }] };
  assert.equal(topicStep('troubleshoot', local), 'stopLocal');
  assert.equal(topicStep('params', local), 'paramPick');
  assert.equal(pageStep(parse('#/instances'), local), 'instances');
  const aliases = { ...empty, instances: { rows: [{ state: 'running', definition: { alias: 'other' } }] } };
  assert.equal(pageStep(parse('#/instances'), aliases), 'stop');
  assert.equal(nextStep(aliases), 'find');
  assert.equal(pageStep(parse('#/workspace'), { ...empty, current: { file: 'a.gguf' } }), 'studio');
  for (const id of ['connect', 'api']) assert.doesNotMatch(steps[id][1], /key|secret/i);
});

test('transfer and failed-task guides lead to Downloads without starting another job', () => {
  for (const [run, target] of [[{ task_id: 'a' }, 'progress'], [{ error: {} }, 'failed'], [{ cancelled: true }, 'failed']]) {
    const state = { ...empty, run };
    assert.equal(topicStep('acquire', state), target);
    assert.equal(pageStep(parse('#/downloads'), state), target);
    assert.equal(steps[target][0], 'downloads');
  }
});

test('download completion hands off to startup even before the run ends', () => {
  for (const state of ['done', 'skipped']) {
    const s = { ...empty, run: { task_id: 1, steps: { download: { state } } } };
    assert.equal(nextStep(s), 'waiting');
    assert.equal(steps[nextStep(s)][0], 'workspace');
  }
});

test('download help follows the transfer even while a different model serves chat', () => {
  const s = { ...empty, instance: { state: 'running' }, run: { task_id: 42 } };
  assert.equal(nextStep(s), 'chat');
  assert.equal(topicStep('acquire', s), 'progress');
  assert.equal(pageStep(parse('#/downloads'), s), 'progress');
});

test('a paused import takes priority over existing files and a stale step number', () => {
  const s = { ...empty, library: [{}], current: { file: 'old.gguf' }, settings: { onboarding: { guide: 'import' } } };
  assert.equal(resumeStep(s, 3), 'import');
  assert.match(steps.library[1], /data-to="chat"/);
});

test('a failed launch keeps the tutorial on the actionable recovery notice', () => {
  const s = { ...empty, run: { task_id: 'a', error: { step: 'launch' } }, instance: { state: 'error' } };
  assert.equal(nextStep(s), 'recovery');
  assert.equal(pageStep(parse('#/prepare'), s), 'recovery');
  assert.deepEqual(steps.recovery, ['prepare', '.run-block .launch-check button']);
  assert.equal(topicStep('troubleshoot', s), 'recovery');
});
