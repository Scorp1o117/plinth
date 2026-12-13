import { outcomeOf } from './downloadreg.js';

// Pure decisions shared by the first conversation and the independent Help topics.
export const topics = {
  choose: 'discover', acquire: 'download', launch: 'start', chat: 'chat',
  params: 'tuning', connect: 'terminal', troubleshoot: 'pulse',
};

export function autoOpen(settings) {
  const o = settings?.onboarding || {};
  return !o.done && !o.skipped && !o.dont_show && !o.dontShow && !Number(o.step)
    && !o.choices?.model && !o.guide && !settings?.network_first_run?.checked_at;
}

export function replied(chat, previous) {
  const m = chat.messages.at(-1);
  return m && m !== previous && m.role === 'assistant' && m.requestId && m.requestId === chat.id
    && m.done && !m.failed && !m.cancelled && !chat.stopPending && !!m.content?.trim();
}

export function transferStep(run) {
  if (run?.error?.step === 'launch') return 'recovery';
  const result = outcomeOf(run);
  if (run?.error || run?.cancelled || ['failed', 'cancelled', 'startup_failed'].includes(result)) return 'failed';
  if (!run?.task_id || run.finished) return null;
  return result === 'done' ? 'waiting' : 'progress';
}

export function resumeStep(s, step) {
  const next = nextStep(s);
  if (!['find', 'library'].includes(next)) return next;
  if (s.settings?.onboarding?.guide === 'import') return 'import';
  return s.current?.file && step >= 3 ? 'prepare' : next;
}

export function nextStep(s) {
  if (s.instance?.state === 'running') return 'chat';
  const transfer = transferStep(s.run);
  if (transfer) return transfer;
  if (s.instance?.state === 'failed' || s.instance?.state === 'error') return 'logs';
  if (['starting', 'stopping'].includes(s.instance?.state)) return 'waiting';
  if (s.libraryIndexing) return 'indexing';
  if (s.libraryError) return 'libraryError';
  return s.library.length ? 'library' : 'find';
}

export function topicStep(topic, s) {
  const next = nextStep(s);
  switch (topic) {
    case 'choose': return 'find';
    case 'acquire': return transferStep(s.run) || 'find';
    case 'launch': return next === 'chat' ? 'running' : s.current?.file && ['library', 'find'].includes(next) ? 'prepare' : next;
    case 'chat': return next;
    case 'params': return s.library.length ? 'paramPick' : next === 'chat' ? 'find' : next;
    case 'connect': return 'connect';
    case 'troubleshoot': return ['failed', 'recovery'].includes(next) ? next : next === 'chat' ? 'stopLocal' : 'instances';
    default: return next;
  }
}

// Only the visible panel is searched. Library rows and live server cards share action names.
export const steps = {
  find: ['models/find', '#q'],
  import: ['models/find', '#imp-path'],
  library: ['models/downloaded', '[data-lib-id] [data-action="asset-use"], [data-lib-id] [data-action="goto"][data-to="chat"]'],
  prepare: ['prepare', '#btn-run'],
  progress: ['downloads', '#h-download-active'],
  recovery: ['prepare', '.run-block .launch-check button'],
  failed: ['downloads', '[data-action="dl-details"]'],
  chat: ['chat', '#chat-in'],
  studio: ['workspace', '#slab-main'],
  running: ['workspace', '#slab-main'],
  waiting: ['workspace', '#slab'],
  indexing: ['models/downloaded', '#h-model-library'],
  libraryError: ['settings', '#h-storage'],
  paramPick: ['models/downloaded', '[data-lib-id] [data-action="asset-params"]'],
  preset: [null, '#p-preset'],
  context: [null, '#p-ctx, #ctx-num'],
  file: [null, '#params-file-fold > summary'],
  backup: [null, '#params-problem, #params-file-fold > summary'],
  connect: ['instances', '#h-insapi'],
  stop: ['instances', '[data-action="ins-stop"]:not([aria-disabled="true"])'],
  stopLocal: ['workspace', '#ws-stop'],
  logs: ['monitor/logs', '#m-logs'],
  engines: ['engines', '#h-englist'],
  settings: ['settings', '#h-netdiag'],
  overview: ['monitor/live', '#m-live'],
  api: ['monitor/api', '#h-api-gw'],
  bench: ['monitor/bench', '#h-bench'],
  help: ['help/help', '#h-tour'],
  feedback: ['help/feedback', '#h-issue'],
  instances: ['instances', '#h-inslist'],
  downloads: ['downloads', '#h-download-recent'],
  tuning: ['prepare/config', '#ctx-num, select'],
};

export function pageStep({ panel, tab }, s) {
  const next = nextStep(s);
  switch (panel) {
    case 'assets': return ['progress', 'failed'].includes(next) ? next : s.library.length ? 'library' : 'import';
    case 'models': return 'find';
    case 'prepare': return ['failed', 'progress', 'recovery'].includes(next) ? next : s.current?.file ? 'prepare' : next;
    case 'downloads': return transferStep(s.run) || 'downloads';
    case 'params': return 'preset';
    case 'monitor': return tab === 'live' ? 'overview' : tab;
    case 'instances': return s.instances?.rows.some((row) => row.definition && ['running', 'starting'].includes(row.state)) ? 'stop' : 'instances';
    case 'chat': return next;
    case 'workspace': return s.current?.file && ['find', 'library'].includes(next) ? 'studio' : next;
    default: return steps[panel] ? panel : 'help';
  }
}
