import { externalModels } from './external-models.mjs';
import { previewCopy } from '../i18n/external-model-preview.mjs';

// Mount in a dedicated container. Chat owns the local model and routing.
// Pass getLang() and optionally byokChanges. Call destroy() before unmounting.
export function externalModelPreview(root, { host, localModel, lang, changes }) {
  const session = externalModels(host);
  const copy = previewCopy[lang] ?? previewCopy.en;
  const doc = root.ownerDocument;
  function element(tag, text = '', className = '') {
    const node = doc.createElement(tag);
    node.className = className;
    node.textContent = text;
    return node;
  }
  function line(label, value) {
    const row = element('div', label + ' · ');
    row.append(element('bdi', value));
    return row;
  }

  const card = element('section', '', 'card');
  card.style.overflowWrap = 'anywhere';
  const status = element('div', '', 'hint');
  status.setAttribute('role', 'status');
  status.tabIndex = -1;
  const details = element('div', '', 'field');
  const actions = element('div', '', 'chips');
  const local = line(copy.local, localModel || copy.none);
  local.tabIndex = -1;
  card.append(local, details, status, actions);
  root.replaceChildren(card);

  let destroyed = false;
  let revision = 0;
  function render(message = '') {
    revision++;
    const snapshot = session.state;
    const { kind, target, models } = snapshot;
    details.replaceChildren();
    actions.replaceChildren();
    status.textContent = message;
    if (kind === 'idle') return;
    if (kind === 'failed') {
      status.textContent = copy.failed;
      return;
    }
    const protocol = target.protocol === 'openai' ? copy.openai : 'Ollama';
    details.append(line(copy.external, protocol), element('code', target.modelsUrl));

    function button(label, run, primary = false) {
      const node = element('button', label, primary ? 'btn btn-primary' : 'btn btn-outline');
      node.type = 'button';
      node.onclick = async () => {
        if (destroyed || session.state !== snapshot) return;
        const focused = doc.activeElement === node;
        const pending = run();
        render();
        if (focused) (pending ? status : local).focus();
        const current = revision;
        await pending;
        // An older completion must not reset a newer picker or a revocation notice.
        if (!destroyed && pending && current === revision) {
          render();
          if (doc.activeElement === status) details.querySelector('select')?.focus();
        }
      };
      actions.append(node);
      return node;
    }
    if (kind === 'preview') {
      details.append(element('div', target.keyRef ? copy.saved : copy.anonymous));
      status.textContent = copy.preview;
      button(copy.confirm, () => session.confirm(snapshot), true);
    } else if (kind === 'ready' && models.length) {
      status.textContent = copy.ready;
      const select = element('select');
      select.style.maxWidth = '100%';
      select.setAttribute('aria-label', copy.choose);
      select.append(element('option', copy.choose));
      for (const row of models) select.append(element('option', row.id));
      details.append(select);
      const choose = button(copy.select, () => session.select(models[select.selectedIndex - 1]), true);
      choose.disabled = true;
      select.onchange = () => { choose.disabled = select.selectedIndex < 1; };
    } else if (kind === 'selected') {
      details.append(line(copy.candidate, snapshot.model));
      status.textContent = copy.selected;
    } else {
      status.textContent = kind === 'ready' ? copy.empty : kind === 'loading' ? copy.loading : copy.check;
    }
    button(copy.cancel, () => session.cancel());
  }

  function revoke() {
    if (destroyed || session.state.kind === 'idle') return;
    session.revoke();
    render(copy.revoked);
  }
  // Keep only the render revision for a displayed copy, never a stale profile.
  const issued = new WeakMap();
  function readCandidate() {
    const { kind, target, model } = session.state;
    if (kind === 'selected') return { protocol: target.protocol, baseUrl: target.baseUrl, model };
  }

  changes?.addEventListener('change', revoke);
  return {
    prepare(profile) {
      if (destroyed) return;
      try { session.prepare(profile); }
      catch { render(copy.failed); return; }
      render();
    },
    get candidate() {
      const copy = readCandidate();
      if (copy) issued.set(copy, revision);
      return copy;
    },
    // Pass the original display object back after any UI wait. Never forward its
    // fields. This synchronous handoff is not permission to send: the host must
    // recheck the saved binding under its own lock before dispatch.
    handoff(displayed, receive) {
      if (destroyed || issued.get(displayed) !== revision) return false;
      const current = readCandidate();
      if (!current) return false;
      receive(current);
      return true;
    },
    cancel() { if (!destroyed) { session.cancel(); render(); } },
    revoke,
    destroy() {
      if (destroyed) return;
      destroyed = true;
      changes?.removeEventListener('change', revoke);
      session.cancel();
      root.replaceChildren();
    },
  };
}
