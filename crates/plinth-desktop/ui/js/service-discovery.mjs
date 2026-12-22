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
  if (/^\/+$/.test(url.pathname)) url.pathname = openai ? '/v1' : '/api';
  // One stable normalization: strip every trailing slash at once, preserving middle path segments.
  const base = url.href.replace(/\/+$/, '');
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

function serviceRows(services) {
  return (Array.isArray(services) ? services : [])
    .filter(row => row && typeof row.protocol === 'string' && typeof row.baseUrl === 'string')
    .map(({ protocol, baseUrl }) => ({ protocol, baseUrl }));
}

/**
 * Add one explicit external service registration from the existing description. Metadata only:
 * no network, probing, routing or key handling happens here. Duplicate protocol/address pairs are
 * idempotent and the input array is never mutated.
 */
export function addExternalService(services, protocol, baseUrl) {
  const description = describeService(protocol, baseUrl);
  const rows = serviceRows(services);
  if (rows.some(row => row.protocol === description.protocol && row.baseUrl === description.baseUrl)) {
    return { services: rows, added: false, description };
  }
  rows.push({ protocol: description.protocol, baseUrl: description.baseUrl });
  return { services: rows, added: true, description };
}

/** Remove one registration by the same canonical protocol/address description. */
export function removeExternalService(services, protocol, baseUrl) {
  const description = describeService(protocol, baseUrl);
  const rows = serviceRows(services);
  const kept = rows.filter(row => !(row.protocol === description.protocol && row.baseUrl === description.baseUrl));
  return { services: kept, removed: kept.length !== rows.length, description };
}
