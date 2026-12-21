function listKey(protocol) {
  if (protocol === 'openai') return 'data';
  if (protocol === 'ollama') return 'models';
  throw new TypeError('Unsupported service protocol');
}

/**
 * Describe one explicit HTTP(S) API base. Supply the full prefix for proxies
 * (e.g. /tenant/v1 or /tenant/api). Only a bare origin gets a default prefix.
 * URLs are public metadata. Never pass secrets in paths. This does not authorize
 * network access, select a model, or assert any inference capabilities.
 */
export function describeService(protocol, baseUrl) {
  listKey(protocol);
  if (typeof baseUrl !== 'string' || !/^https?:\/\/[^/]/i.test(baseUrl)
      || /[\\?#\s\u0000-\u001f\u007f-\u009f]/u.test(baseUrl)
      || baseUrl.split('/')[2].includes('@')
      || /\/(?:\.|%2e){1,2}(?:\/|$)/i.test(baseUrl)) {
    throw new TypeError('Invalid service base URL');
  }
  let url;
  try {
    url = new URL(baseUrl);
  } catch {
    // Native URL errors can echo the input.
    throw new TypeError('Invalid service base URL');
  }
  const openai = protocol === 'openai';
  if (url.pathname === '/') url.pathname = openai ? '/v1' : '/api';
  const base = url.href.replace(/\/$/, '');
  return { protocol, baseUrl: base, modelsUrl: base + (openai ? '/models' : '/tags') };
}

function validId(value) {
  return typeof value === 'string' && value.trim() !== '';
}

/**
 * Parse a decoded JSON success response for this protocol. Keep exact,
 * case-sensitive IDs in first-seen order. An empty list is a valid result.
 * The caller handles HTTP errors and retains original engine diagnostics.
 */
export function parseModels(protocol, payload) {
  const key = listKey(protocol);
  const rows = payload?.[key];
  if (!Array.isArray(rows) || payload.error != null) {
    throw new TypeError('Invalid model list response');
  }
  const ids = new Set();
  for (const row of rows) {
    let id = protocol === 'openai' ? row?.id : row?.model;
    // Older Ollama rows may omit the tag. A malformed tag must not redirect to the display name.
    if (protocol === 'ollama' && (id == null || (typeof id === 'string' && !id.trim()))) {
      id = row?.name;
    }
    if (!validId(id)) throw new TypeError('Invalid model identifier');
    ids.add(id);
  }
  return Array.from(ids, id => ({ id }));
}
