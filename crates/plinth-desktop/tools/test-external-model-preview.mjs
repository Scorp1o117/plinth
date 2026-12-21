import { test } from 'node:test';
import assert from 'node:assert/strict';
import { chatTarget } from '../ui/js/screens/chat-target.mjs';
import { savedOpenAIList } from '../ui/js/saved-openai-list.mjs';
import { externalModelPreview } from '../ui/js/external-model-preview.mjs';

// Only the DOM operations used by the standalone view. No browser or network.
class Element {
  children = [];
  style = {};
  attrs = {};
  selectedIndex = 0;
  constructor(tag, doc) { this.tag = tag; this.ownerDocument = doc; }
  set innerHTML(_) { throw new Error('Unexpected HTML'); }
  set textContent(value) { this.text = value; this.children = []; }
  get textContent() { return [this.text, ...this.children.map(c => c.textContent)].join(''); }
  append(...nodes) { this.children.push(...nodes); }
  replaceChildren(...nodes) { this.text = ''; this.children = nodes; }
  setAttribute(key, value) { this.attrs[key] = value; }
  all(tag) { return [this, ...this.children.flatMap(c => c.all(tag))].filter(c => c.tag === tag); }
  querySelector(tag) { return this.all(tag)[0]; }
  focus() { this.ownerDocument.activeElement = this; }
  click() { if (!this.disabled) { this.focus(); return this.onclick(); } }
}

const profile = { protocol: 'openai', baseUrl: 'https://one.invalid', keyRef: 'fixture-ref', model: 'saved' };
const other = { protocol: 'ollama', baseUrl: 'http://[::1]:11434' };
const result = { data: [{ id: 'Same' }, { id: '<img src=x>' }] };

function mount(lang, listModels, checkByokTarget = () => profile, previous) {
  const doc = { createElement(tag) { return new Element(tag, this); } };
  const root = previous?.root ?? doc.createElement('main');
  const changes = previous?.changes ?? new EventTarget();
  const view = externalModelPreview(root, {
    localModel: 'Same', lang, changes, host: { listModels, checkByokTarget },
  });
  const first = () => root.querySelector('button');
  const cancel = () => root.all('button').at(-1).click();
  const pick = index => {
    const select = root.querySelector('select');
    select.selectedIndex = index;
    select.onchange();
  };
  return { root, view, first, cancel, pick, changes };
}

for (const lang of ['zh-CN', 'en']) {
  const zh = lang === 'zh-CN';
  const local = zh ? '本地模型 · Same' : 'Local model · Same';
  test(lang + ' clearly separates local, service and candidate without auto-selecting', async () => {
    const calls = [];
    const { root, view, first, pick, cancel } = mount(lang, target => { calls.push(target); return result; });
    view.prepare(profile);
    assert.ok(root.textContent.includes(local));
    assert.ok(root.textContent.includes(zh ? '外部服务 · 兼容 OpenAI' : 'External service · OpenAI-compatible'));
    assert.ok(root.textContent.includes('https://one.invalid/v1/models'));
    assert.ok(root.textContent.includes(zh ? '使用已保存的凭据' : 'Use saved credentials'));
    assert.equal(first().textContent, zh ? '确认获取模型列表' : 'Confirm and load models');
    assert.equal(calls.length, 0);
    assert.doesNotMatch(root.textContent, /fixture-ref/);
    const confirm = first();
    await confirm.click();
    // Replay a stale handler without focusing a detached button.
    await confirm.onclick();
    assert.equal(calls.length, 1);
    assert.equal(calls[0].keyRef, profile.keyRef);
    assert.ok(root.textContent.includes(zh ? '尚未验证' : 'unverified'));
    const select = root.querySelector('select');
    assert.equal(root.ownerDocument.activeElement, select);
    assert.equal(select.attrs['aria-label'], zh ? '选择外部候选模型' : 'Choose an external candidate');
    assert.equal(select.children[2].textContent, '<img src=x>');
    assert.equal(first().disabled, true);
    pick(1);
    assert.equal(view.candidate, undefined);
    await first().click();
    assert.ok(root.textContent.includes(local));
    assert.ok(root.textContent.includes(zh ? '外部候选模型 · Same' : 'External candidate · Same'));
    assert.deepEqual(view.candidate, { protocol: 'openai', baseUrl: profile.baseUrl, model: 'Same' });
    await cancel();
    assert.equal(view.candidate, undefined);
    assert.equal(root.textContent, local);
  });

  test(lang + ' empty, invalid and failed services preserve local choice and redact errors', async () => {
    let calls = 0;
    const { root, view, first } = mount(lang, () => {
      if (calls++) throw new Error('private diagnostic');
      return { models: [] };
    });
    view.prepare(other);
    assert.ok(root.textContent.includes('Ollama'));
    assert.ok(root.textContent.includes(zh ? '不使用凭据' : 'No credentials'));
    assert.ok(root.textContent.includes('http://[::1]:11434/api/tags'));
    await first().click();
    assert.ok(root.textContent.includes(zh ? '没有返回可选模型' : 'returned no models'));
    assert.equal(root.querySelector('select'), undefined);
    view.prepare(other);
    await first().click();
    const failed = root.textContent;
    assert.ok(failed.includes(local));
    assert.ok(failed.includes(zh ? '无法完成预览' : 'Preview unavailable'));
    assert.doesNotMatch(failed, /private diagnostic/);
    view.prepare({ ...profile, baseUrl: 'https://fixture-ref@one.invalid' });
    assert.equal(root.textContent, failed);
    assert.equal(calls, 2);
    assert.equal(view.candidate, undefined);
  });

  test(lang + ' profile change during selection retires the candidate and late response', async () => {
    let resolve, count = 0;
    const check = new Promise(done => { resolve = done; });
    const { root, view, changes, first, pick } = mount(lang, () => result, () => ++count === 3 ? check : profile);
    view.prepare(profile);
    await first().click();
    pick(2);
    const pending = first().click();
    changes.dispatchEvent(new Event('change'));
    resolve(profile);
    await pending;
    assert.equal(view.candidate, undefined);
    assert.ok(root.textContent.includes(local));
    assert.ok(root.textContent.includes(zh ? '授权已变更' : 'Authorization changed'));
    assert.doesNotMatch(root.textContent, /one\.invalid|<img/);
  });
}

test('an old response cannot erase a newer selection or reactivate a detached control', async () => {
  let resolve, oldSignal;
  const pending = new Promise(done => { resolve = done; });
  const { root, view, first, pick } = mount('en', (target, signal) => {
    if (target.protocol === 'openai') return result;
    oldSignal = signal;
    return pending;
  });
  view.prepare(other);
  const old = first().click();
  await Promise.resolve();
  const oldCancel = first();
  view.prepare(profile);
  assert.equal(oldSignal.aborted, true);
  await first().click();
  pick(1);
  const selected = root.querySelector('select');
  await oldCancel.click();
  resolve({ models: [{ name: 'Late' }] });
  await old;
  assert.equal(root.querySelector('select'), selected);
  assert.equal(selected.selectedIndex, 1);
  await first().click();
  assert.equal(view.candidate.protocol, 'openai');
  view.revoke();
  assert.equal(view.candidate, undefined);
});

for (const action of ['cancel', 'destroy']) {
  test(action + ' aborts the pending host and ignores late failure', async () => {
    let reject, signal;
    const pending = new Promise((_, fail) => { reject = fail; });
    const { root, view, first, cancel, changes } = mount('en', (_, s) => { signal = s; return pending; });
    view.prepare(other);
    const loading = first().click();
    await Promise.resolve();
    assert.match(root.textContent, /Loading models/);
    if (action === 'cancel') await cancel();
    else view.destroy();
    assert.equal(signal.aborted, true);
    reject(new Error('late failure'));
    await loading;
    changes.dispatchEvent(new Event('change'));
    assert.equal(root.textContent, action === 'cancel' ? 'Local model · Same' : '');
    assert.equal(view.candidate, undefined);
  });
}

test('handoff re-reads public fields and rejects copies after any selection change', async () => {
  const { view, first, pick, changes } = mount('en', target =>
    target.protocol === 'openai' ? result : { models: [{ name: 'Same' }] });
  const received = [];
  const receive = value => received.push(value);
  async function choose(target = profile) {
    view.prepare(target);
    await first().click();
    pick(1);
    await first().click();
    assert.equal(view.candidate.model, 'Same');
    return view.candidate;
  }

  const displayed = await choose();
  assert.equal(view.handoff({ ...displayed }, receive), false);
  Object.assign(displayed, { model: 'changed', keyRef: 'fixture' });
  assert.equal(view.handoff(displayed, receive), true);
  assert.notEqual(received[0], displayed);
  assert.deepEqual(received[0], { protocol: 'openai', baseUrl: profile.baseUrl, model: 'Same' });

  const queued = Promise.resolve().then(() => view.handoff(displayed, receive));
  changes.dispatchEvent(new Event('change'));
  assert.equal(await queued, false);
  for (const invalidate of [view.revoke, view.cancel, () => choose(other), view.destroy]) {
    const stale = await choose();
    await invalidate();
    assert.equal(view.handoff(stale, receive), false);
    if (invalidate !== view.destroy) {
      await choose();
      assert.equal(view.handoff(stale, receive), false);
    }
  }
  assert.equal(received.length, 1);
});

// The saved OpenAI host takes only a reference. It returns decoded { data: [{ id }] }
// or rejects. Broken envelopes below exercise the caller defensively, not a wire API.
test('saved list refresh cannot retain a previous candidate or publish a partial catalog', async () => {
  const saved = { ...profile, baseUrl: 'https://one.invalid/team/v1/' };
  for (const [response, expected] of [
    [() => { throw new Error('byok_request_failed'); }, /Preview unavailable/],
    [() => ({ data: [{ id: 'partial' }, { id: '   ' }] }), /Preview unavailable/],
    [() => ({ data: [{ id: 'partial' }], error: 'private failure' }), /Preview unavailable/],
    [() => ({ data: [{ id: 'partial' }, { id: 42 }] }), /Preview unavailable/],
    [() => ({ data: [] }), /returned no models/],
  ]) {
    const calls = [];
    function listByRef(keyRef) {
      calls.push(keyRef);
      return calls.length === 1 ? { data: [{ id: 'prior' }] } : response();
    }
    const { root, view, first, pick } = mount('en', target => listByRef(target.keyRef), () => saved);
    view.prepare(saved);
    assert.equal(root.querySelector('code').textContent, 'https://one.invalid/team/v1/models');
    await first().click();
    pick(1);
    await first().click();
    const old = view.candidate;
    assert.equal(old.model, 'prior');
    const received = [];
    view.prepare(saved);
    assert.equal(view.handoff(old, value => received.push(value)), false);
    await first().click();
    assert.deepEqual(calls, [saved.keyRef, saved.keyRef]);
    assert.match(root.textContent, expected);
    assert.match(root.textContent, /Local model · Same/);
    assert.doesNotMatch(root.textContent, /prior|partial|byok_request_failed|private failure|fixture-ref/);
    assert.equal(root.querySelector('select'), undefined);
    assert.equal(view.candidate, undefined);
    assert.equal(view.handoff(old, value => received.push(value)), false);
    assert.deepEqual(received, []);
  }
});

test('saved list recheck finishing after a source switch cannot retire a newer handoff', async () => {
  const next = { ...profile, baseUrl: 'https://two.invalid', keyRef: 'ref-two' };
  for (const outcome of ['resolve', 'reject']) {
    const checking = Promise.withResolvers();
    const pending = Promise.withResolvers();
    const calls = [];
    const { root, view, first, pick } = mount('en', ({ keyRef }) => {
      calls.push(keyRef);
      return { data: [{ id: 'Same' }, { id: 'Same' }] };
    }, ref => {
      if (ref === next.keyRef) return next;
      if (!calls.length) return profile;
      checking.resolve();
      return pending.promise;
    });
    view.prepare(profile);
    const old = first().click();
    await checking.promise; // The first listing has returned, but its binding is still being checked.
    view.prepare(next);
    await first().click();
    assert.equal(root.querySelector('select').children.length, 2); // placeholder + one deduplicated ID
    pick(1);
    await first().click();
    const displayed = view.candidate;
    const before = root.textContent;
    pending[outcome](outcome === 'resolve' ? profile : new Error('stale binding'));
    await old;
    assert.deepEqual(calls, [profile.keyRef, next.keyRef]);
    assert.equal(root.textContent, before);
    const received = [];
    assert.equal(view.handoff(displayed, value => received.push(value)), true);
    assert.deepEqual(received, [{ protocol: 'openai', baseUrl: next.baseUrl, model: 'Same' }]);
  }
});

for (const action of ['destroy and remount', 'rebind the same model']) {
  test('saved preview cancels a delayed prepare once after ' + action, async () => {
    let saved = profile;
    const check = ref => ref === saved.keyRef ? saved : null;
    const target = chatTarget({ byok: () => saved, checkByokTarget: check });
    const started = Promise.withResolvers();
    const delayed = Promise.withResolvers();
    const calls = [];
    const list = savedOpenAIList(() => target.state, {
      prepare(ref) {
        calls.push(['prepare', ref]);
        started.resolve();
        return calls.length === 1 ? delayed.promise : 'current';
      },
      review(id) { calls.push(['review', id]); return result; },
      cancel(id) { calls.push(['cancel', id]); },
    });
    await target.preview();
    const initial = target.state;
    assert.equal(initial.kind, 'verified');
    const old = mount('en', list, check);
    old.view.prepare(profile);
    assert.deepEqual(calls, []);
    const detached = old.first();
    const pending = detached.click();
    await started.promise;

    let active = old;
    if (action === 'destroy and remount') {
      old.view.destroy();
      active = mount('en', list, check, old);
      // Keep the verified snapshot identical so only teardown can cancel the old request.
      assert.equal(target.state, initial);
    } else {
      saved = { ...profile, keyRef: 'ref-two', baseUrl: 'https://two.invalid' };
      target.invalidate();
      old.changes.dispatchEvent(new Event('change'));
      await target.preview();
      assert.equal(target.state.keyRef, saved.keyRef);
    }
    active.view.prepare({ protocol: 'openai', ...target.state });
    await detached.click();
    assert.deepEqual(calls, [['prepare', profile.keyRef]]);
    await active.first().click();
    active.pick(1);
    await active.first().click();
    const displayed = active.view.candidate;
    assert.deepEqual(displayed, { protocol: 'openai', baseUrl: saved.baseUrl, model: 'Same' });

    delayed.resolve('obsolete');
    await pending;
    assert.deepEqual(calls, [
      ['prepare', profile.keyRef], ['prepare', saved.keyRef],
      ['review', 'current'], ['cancel', 'obsolete'],
    ]);
    const received = [];
    assert.equal(active.view.handoff(displayed, value => received.push(value)), true);
    assert.deepEqual(received, [displayed]);
    active.view.destroy();
  });
}
