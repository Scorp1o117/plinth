// Host-side explicit confirmation and single execution for the first built-in
// side-effect-free local MCP tool. The trusted host keeps this factory object
// and exposes only handle to the MCP client. This module uses no shell,
// network, filesystem or credentials; execution only projects the model
// discovery result that the host already approved for publication.
import { createConfiguredModelDiscovery, listModelsTool } from './mcp-list-models.mjs';

const TOOL = listModelsTool.name;
const ARGUMENTS = '{}';

function plainObject(value) {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) return false;
  const prototype = Object.getPrototypeOf(value);
  return prototype === Object.prototype || prototype === null;
}

function error(code, message, id = null) {
  return { jsonrpc: '2.0', id, error: { code, message } };
}

function validId(id) {
  return typeof id === 'string' || Number.isSafeInteger(id);
}

function own(object, key) {
  return Object.prototype.hasOwnProperty.call(object, key);
}

// Only the exact built-in tool with no arguments is accepted. The returned
// binding is what the host displays and what confirmation consumes; request
// fields such as _meta never affect it.
function validateCall(request) {
  if (!plainObject(request)
      || !own(request, 'jsonrpc') || request.jsonrpc !== '2.0'
      || !own(request, 'method') || typeof request.method !== 'string'
      || !own(request, 'id') || !validId(request.id)) {
    return { error: error(-32600, 'Invalid Request') };
  }
  const id = request.id;
  if (request.method !== 'tools/call') return { error: error(-32601, 'Method not found', id) };
  const params = own(request, 'params') ? request.params : {};
  if (!plainObject(params)
      || Reflect.ownKeys(params).some(key => typeof key !== 'string'
        || !['name', 'arguments', '_meta'].includes(key))
      || !own(params, 'name') || params.name !== TOOL) {
    return { error: error(-32602, 'Invalid params', id) };
  }
  const args = own(params, 'arguments') ? params.arguments : {};
  if (!plainObject(args) || Reflect.ownKeys(args).length) {
    return { error: error(-32602, 'Invalid params', id) };
  }
  return { id, binding: Object.freeze({ tool: TOOL, arguments: ARGUMENTS }) };
}

// One host-owned confirmed execution session per caller. Publication consent
// still goes through createConfiguredModelDiscovery; confirmation of a call
// does not grant access or widen that consent. The host shows the exact tool
// and arguments to the person and passes the original ticket to confirmCall.
export function createConfirmedModelTools() {
  const discovery = createConfiguredModelDiscovery();
  let pending;
  let epoch = 0;

  function authorized() {
    const listed = discovery.handle({ jsonrpc: '2.0', id: 0, method: 'tools/list' });
    return listed?.result?.tools?.some(tool => tool.name === TOOL) === true;
  }

  function beginConfiguration(profile, source) {
    pending = undefined;
    epoch++;
    return discovery.beginConfiguration(profile, source);
  }

  function acceptSnapshot(ticket, snapshot) {
    return discovery.acceptSnapshot(ticket, snapshot);
  }

  function revoke() {
    pending = undefined;
    epoch++;
    discovery.revoke();
  }

  function prepareCall(request) {
    // A new call attempt retires any older pending confirmation first.
    pending = undefined;
    const checked = validateCall(request);
    if (checked.error) return { ok: false, response: checked.error };
    if (!authorized()) {
      return { ok: false, response: error(-32001, 'Model discovery not authorized', checked.id) };
    }
    const ticket = Object.freeze({ tool: checked.binding.tool, arguments: checked.binding.arguments });
    pending = { ticket, id: checked.id, binding: checked.binding, epoch };
    return { ok: true, ticket };
  }

  function confirmCall(ticket) {
    if (!pending || pending.ticket !== ticket || pending.epoch !== epoch) {
      return { ok: false, reason: 'rejected' };
    }
    const call = pending;
    // Consume before any check or execution: duplicate, delayed or replayed
    // confirmations cannot run the tool again, even when this attempt fails.
    pending = undefined;
    try {
      if (!authorized()) return { ok: false, reason: 'rejected' };
      const response = discovery.handle({
        jsonrpc: '2.0', id: call.id, method: 'tools/call',
        params: { name: call.binding.tool, arguments: {} },
      });
      return { ok: true, response };
    } catch {
      return { ok: false, reason: 'rejected' };
    }
  }

  function cancelCall(ticket) {
    if (!pending || pending.ticket !== ticket) return false;
    pending = undefined;
    return true;
  }

  function handle(request) {
    if (request?.method !== 'tools/call') return discovery.handle(request);
    const checked = validateCall(request);
    if (checked.error) return checked.error;
    if (!authorized()) return error(-32001, 'Model discovery not authorized', checked.id);
    // The client-facing handle never executes. Only the host's explicit
    // prepareCall -> confirmCall path can run one confirmed call.
    return error(-32002, 'Confirmation required', checked.id);
  }

  return Object.freeze({
    beginConfiguration, acceptSnapshot, revoke, prepareCall, confirmCall, cancelCall, handle,
  });
}
