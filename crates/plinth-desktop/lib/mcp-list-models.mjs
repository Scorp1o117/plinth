// Decoded MCP requests only. The trusted host supplies a grant scoped to one
// source and its /v1/models snapshot. Neither can come from tools/call.
export const listModelsTool = {
  name: 'plinth_list_models',
  description: 'List public model IDs and reported input modalities, when known.',
  inputSchema: { type: 'object', properties: {}, additionalProperties: false },
  annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false },
};

// Exact publication consent is essential: an arbitrary token or relative
// filename can look just like a model ID. Also reject recognizable hazards
// even if accidentally included in the grant. Do not rewrite routing keys.
function publicId(id, publicIds) {
  if (typeof id !== 'string' || !id.trim() || !publicIds.has(id)) return false;
  const value = id.trim();
  const path = /^(?:file|unix|https?):|\\|(?:^|\s)(?:[a-z]:|[~/])|(?:^|\/)\.{1,2}(?:\/|$)/i;
  const file = /\.(?:gguf|safetensors|bin|onnx|pt|json|toml|pem|key|env|ya?ml)(?:$|:)/i;
  const credential = /(?:^|[\s/:])(?:sk-|hf_|gh[pousr]_|github_pat_|bearer\s|basic\s)|:[^\s:]+@/i;
  const address = /\b\d{1,3}(?:\.\d{1,3}){3}\b|\[[\da-f:]+\]|::|(?:[\da-f]{1,4}:){7}[\da-f]{1,4}/i;
  const endpoint = /\/\/|localhost|\.(?:local|internal|lan|localdomain)\b|:\d{1,5}(?:\/|$)/i;
  return !/[\p{Cc}\p{Cf}%?#=]/u.test(id)
    && ![path, file, credential, address, endpoint].some(pattern => pattern.test(value));
}

// gateway::instances_models_listing forwards the engine's whole architecture.
// Only publish recognized words. Never infer support from a model name.
function modalities(row) {
  const values = row.architecture?.input_modalities;
  if (!Array.isArray(values) || !values.every(v => typeof v === 'string')) return [];
  const reported = new Set(values.map(v => v.toLowerCase()));
  return ['text', 'image', 'audio', 'video'].filter(v => reported.has(v));
}

function listing(snapshot, publicIds) {
  if (!Array.isArray(snapshot?.data) || snapshot.error != null
      || (snapshot.object !== undefined && snapshot.object !== 'list')) {
    return { isError: true, content: [{ type: 'text', text: 'Model list unavailable' }] };
  }
  const models = new Map();
  for (const row of snapshot.data) {
    const id = row?.id;
    if (!publicId(id, publicIds)) continue;
    // Duplicate rows are ambiguous, as in plinth-engines/src/modality.rs.
    const inputs = models.has(id) ? [] : modalities(row);
    models.set(id, inputs.length ? { id, input_modalities: inputs } : { id });
  }
  const structuredContent = { models: [...models.values()] };
  return { structuredContent, content: [{ type: 'text', text: JSON.stringify(structuredContent) }] };
}

function object(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

// JSON-RPC request/response boundary for discovery only, after initialization.
function dispatch(request, result) {
  const id = request?.id;
  const error = (code, message, replyId = id) => ({ jsonrpc: '2.0', id: replyId, error: { code, message } });
  if (request?.jsonrpc !== '2.0' || typeof request.method !== 'string'
      || !(typeof id === 'string' || Number.isSafeInteger(id))) {
    return error(-32600, 'Invalid Request', null);
  }
  const { method, params = {} } = request;
  const success = result => ({ jsonrpc: '2.0', id, result });

  if (method !== 'tools/list' && method !== 'tools/call') return error(-32601, 'Method not found');
  if (!object(params)) return error(-32602, 'Invalid params');
  if (method === 'tools/list') {
    return success({ tools: result ? [structuredClone(listModelsTool)] : [] });
  }
  if (!result) return error(-32001, 'Model discovery not authorized');
  const { name, arguments: args = {} } = params;
  if (name !== listModelsTool.name || !object(args) || Object.keys(args).length
      || Object.keys(params).some(key => !['name', 'arguments', '_meta'].includes(key))) {
    return error(-32602, 'Invalid params');
  }
  return success(structuredClone(result));
}

// One instance per trusted host session. Only expose handle to the client.
// Select on every source change, including a return to the previous source.
// The one-shot approval belongs to that selection, even across async prompts.
// Keep only the public projection, never a live reference to mutable host data.
export function createModelDiscovery() {
  let pending;
  let result;
  function revoke() {
    pending = undefined;
    result = undefined;
  }
  function selectSource(source, snapshot) {
    revoke();
    if (typeof source !== 'string' || !source.trim()) throw new TypeError('Invalid source');
    const selection = Symbol();
    pending = selection;
    return grant => {
      if (pending !== selection) return false;
      pending = undefined;
      if (grant?.source !== source || grant.authorized !== true || !(grant.publicIds instanceof Set)) return false;
      result = listing(snapshot, grant.publicIds);
      return true;
    };
  }
  return { selectSource, revoke, handle: request => dispatch(request, result) };
}

// Trusted host only. Start a fresh generation BEFORE acquiring each snapshot,
// including refresh, profile switch, rebind and rollback. Revoke immediately
// on loss of consent. Catalog visibility and binding status never grant access.
// Carry the same object through acquisition and the explicit approval prompt.
// Only handle crosses the client boundary.
export function createConfiguredModelDiscovery() {
  let generation;
  let session = createModelDiscovery();
  let awaitingSnapshot = false;

  function revoke() {
    session.revoke();
    session = createModelDiscovery();
    generation = undefined;
    awaitingSnapshot = false;
  }

  function beginConfiguration(profile, source) {
    revoke();
    if (![profile, source].every(value => typeof value === 'string' && value.trim())) {
      throw new TypeError('Invalid discovery configuration');
    }
    generation = Object.freeze({ profile, source });
    awaitingSnapshot = true;
    return generation;
  }

  function acceptSnapshot(ticket, snapshot) {
    if (!awaitingSnapshot || ticket !== generation) return null;
    awaitingSnapshot = false;
    const approve = session.selectSource(ticket.source, snapshot);
    return grant => approve(grant?.generation === ticket ? grant : undefined);
  }

  return { beginConfiguration, acceptSnapshot, revoke, handle: request => session.handle(request) };
}
