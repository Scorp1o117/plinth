// Studio previews the last engine list and gateway status. Neither a cached observation nor
// a memory estimate can disable Start, and a support list or an estimate is a caution beside Start, never a refusal:
// only a fact that makes a start impossible before it is asked for (no engine build, its runtime files missing, a port
// that is not ours) stops one. Everything else is the engine's own answer to the start it is given.
import { escHtml as esc, hasKey, msgText, t } from './i18n.js';
/** A finding that makes the start impossible before it is asked for. */
const block = (e) => ({ ...e, severity: 'block' });
/** A finding the person may still start past: a caution beside Start, with the next step that helps. */
const warn = (e) => ({ ...e, severity: 'warn' });

export function beforeLaunch(gateway, engine, verdict) {
  if (gateway?.listening === false && gateway.error?.code) return block(gateway.error);
  if (engine?.installed === false && !engine.linked) return block({ code: engine.id === 'ninfer' ? 'qeng_ninfer_missing' : engine.id === 'kvmem' ? 'qeng_kvmem_missing' : 'qeng_not_installed', params: { engine: engine.name } });
  if (engine?.launch_missing_runtime?.length) return block({ code: 'launch_runtime', params: { detail: engine.launch_missing_runtime.join(', ') } });
  // A support list and a memory estimate are labels, never a start gate: the person may try, and the engine decides.
  if (engine?.support?.level === 'unsupported' || verdict?.level === 'unsupported') {
    return warn({ code: 'launch_support', params: { detail: engine?.support?.level === 'unsupported'
      ? engine.support.reasons?.join('\n') : msgText(verdict.reason) } });
  }
  if (engine?.ram_note || verdict?.level === 'insufficient') {
    return warn({ code: 'launch_memory', params: { detail: msgText(engine?.ram_note || verdict.reason) } });
  }
  return null;
}

/** The caution beside Start for an advisory finding: the same reason and next step a failure would show, drawn as
 *  advice. Nothing is disabled, nothing is retried and the start is still the person's own click. */
export function launchAdvice(error) {
  const issue = launchIssue(error);
  return `<div class="notice caution launch-advice" role="status">
    <div class="grow"><p class="t-item">${esc(t('launchCheck.before'))}</p><p class="t-meta">${esc(issue.reason)}</p></div>
    <button class="btn btn-ghost sm" data-action="${issue.action}">${esc(issue.label)}</button>
    <details><summary>${esc(t('launchCheck.details'))}</summary><pre dir="auto">${esc(issue.raw)}</pre></details>
  </div>`;
}

// Old history rows and engine crashes can predate server-side redaction. Never dump the
// command line, complete params, run folder or URLs. Limit each excerpt after redacting.
function excerpt(value) {
  if (typeof value !== 'string') return '';
  return value.replace(/\b(?:proxy-)?authorization\s*:[^\r\n]+|https?:\/\/\S+|\b(?:hf_|gh[pousr]_|github_pat_|sk-)[\w-]+/gi, '<redacted>')
    .replace(/(?:--|\b)(?:[\w-]*token|api[_-]?key|access[_-]?key|passw(?:or)?d|secret|bearer)["']?(?:\s*[:=]\s*|\s+)(?:"[^"]*"|'[^']*'|\S+)/gi, '<redacted>')
    .replace(/(?:[a-z]:[\\/]+users[\\/]+|\/(?:home|Users)\/)[^\\/\r\n]+/gi, '<user>')
    .trim().slice(0, 520);
}

const engines = ['choose-engine', 'common.engines'];
const settings = ['open-settings', 'act.open_settings'];
const params = ['open-params', 'act.go_params'];
const prepare = ['choose-location', 'act.go_prepare'];
const logs = ['open-logs', 'act.open_logs'];

function recovery(code, p, raw) {
  const what = hasKey('msg.' + code + '.what') ? t('msg.' + code + '.what', p)
    : hasKey('msg.' + code) ? t('msg.' + code, p)
    : t('launchCheck.unknown');
  switch (code) {
    case 'gateway_port_taken': return [t('launchCheck.port', { port: Number(p.port) || '—' }), settings];
    case 'gateway_open_failed': case 'gateway_failed': return [t('launchCheck.gateway'), settings];
    case 'start_port_in_use': return [t('launchCheck.bind'), logs];
    case 'launch_runtime': return [t('launchCheck.runtime'), engines];
    case 'launch_support': return [t('launchCheck.support'), engines];
    case 'launch_memory': return [t('launchCheck.estimate'), params];
    case 'not_enough_vram': case 'start_out_of_memory': return [t('launchCheck.memory'), params];
    case 'engine_download_needed': case 'qeng_not_installed': case 'no_build': return [t('launchCheck.engine'), prepare];
    case 'qeng_ninfer_missing': case 'qeng_kvmem_missing': return [what, engines];
    case 'qeng_unsupported': return [t('launchCheck.hardware'), engines];
    case 'start_unknown_arch': case 'engine_unknown': return [t('launchCheck.arch'), engines];
    case 'qeng_needs_convert': {
      // Sizes are measured at the conversion target. The legacy drive hint is only a letter on Windows;
      // a slash or backslash is not a volume label. Missing hints must not hide real measurements.
      const sizeKnown = Number.isFinite(p.size) && p.size >= 0;
      const drive = typeof p.drive === 'string' && p.drive.length === 1 && /[a-z]/i.test(p.drive) ? p.drive.toUpperCase() : null;
      const free = Number.isFinite(p.free) && p.free >= 0 ? p.free : null;
      return [sizeKnown ? msgText({ code, params: { ...p, drive, free } }) : what, prepare];
    }
    case 'basalt_serve_python_unready': return [msgText({ code, params: { ...p, detail: excerpt(p.detail) } }), engines];
    case 'start_pack_too_old': return [what, prepare];
    case 'strata_ple_missing': case 'strata_tokenizer_missing': case 'strata_no_ple_source': return [what, prepare];
    case 'start_model_unreadable': case 'shard_missing': case 'not_gguf': case 'model_files_missing': return [what, ['choose-file', 'studio.see_downloaded']];
    // The sentence names the profile and the file and says the saved profile is kept: both halves are the explanation.
    case 'profile_not_in_library': return [msgText({ code, params: p }), ['choose-file', 'studio.see_downloaded']];
    case 'params_file_invalid': case 'params_file_conflict': case 'params_file_unwritable': case 'invalid_preset': case 'profile_unusable': case 'profile_engine_mismatch': return [what, params];
    case 'start_failed': case 'unsupported': case 'engine_crashed':
      if (/0xc0000135|-1073741515|status_dll_not_found|error while loading shared libraries|cannot open shared object file|(?:missing|not found|could not load).*\.dll|\.dll.*(?:missing|not found|was not found)|os error 126\b/i.test(raw)) {
        return [t('launchCheck.dependency'), engines];
      }
      if (/no kernel image is available|invalid device function|not a valid win32 application|os error 193\b|exec format error|wrong elf class/i.test(raw)) {
        return [t('launchCheck.binary'), engines];
      }
      return [code === 'engine_crashed' ? what : t('launchCheck.unknown'), logs];
    default: return [what, logs];
  }
}

export function launchIssue(error) {
  const code = error?.code || 'start_failed', p = error?.params || {};
  const lines = [p.engine_error, p.detail, p.reason, p.exit_code, p.engine, p.missing].map(excerpt).filter(Boolean);
  if (Number.isInteger(p.port)) lines.push('port ' + p.port);
  const raw = [...new Set([code, ...lines])].join('\n');
  const [reason, [action, key]] = recovery(code, p, raw);
  return { reason, action, label: t(key), raw };
}

export function launchNotice(error, { preview = false, downloaded = false, button = true } = {}) {
  const issue = launchIssue(error);
  const title = downloaded ? t('launchCheck.downloaded') : t('studio.the_engine_didnt_start');
  return `<div class="launch-check" role="status">
    <div>${preview ? '' : `<strong>${esc(title)}</strong>`}<p>${esc(issue.reason)}</p></div>
    ${button ? `<button class="btn btn-outline sm" data-action="${issue.action}">${esc(issue.label)}</button>` : `<span class="t-meta">${esc(t('launchCheck.next', { action: issue.label }))}</span>`}
    <details><summary>${esc(t('launchCheck.details'))}</summary><pre dir="auto">${esc(issue.raw)}</pre></details>
  </div>`;
}
