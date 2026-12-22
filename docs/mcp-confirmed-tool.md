# Confirmed single execution for the first local MCP tool

`crates/plinth-desktop/lib/mcp-confirmed-tool.mjs` adds the host-side execution
gate for the first built-in side-effect-free local MCP tool,
`plinth_list_models`. It builds on the read-only discovery adapter and does not
replace its publication consent. No shell, external request, filesystem read,
credential or personal data is used; execution returns the already-approved
model projection once.

## Host contract

1. The trusted host owns one `createConfirmedModelTools()` instance per caller
   session. Expose only `handle` to the MCP client. Keep `prepareCall`,
   `confirmCall`, `cancelCall`, `beginConfiguration`, `acceptSnapshot` and
   `revoke` under host control.
2. Publication consent still follows `docs/mcp-model-discovery.md`: start a
   configuration generation before every snapshot acquisition and approve exact
   public IDs for that generation. Confirming a tool call never grants model
   IDs, changes a source or widens consent.
3. On a decoded `tools/call`, the host calls `prepareCall(request)`. Only
   `tools/call` for `plinth_list_models` with omitted or empty JSON-object
   arguments is valid; extra properties, extra arguments, arrays, primitives and
   prototype tricks are rejected. `_meta` is tolerated as protocol metadata but
   ignored: it never authorizes a call or alters the binding. A valid,
   already-authorized call returns a frozen ticket naming the exact tool and
   canonical arguments (`plinth_list_models`, `{}`) without executing anything.
4. Show that exact ticket to the person and call `confirmCall(ticket)` only
   after explicit confirmation. The original ticket object is required;
   cloned or spread objects and tickets from another host are rejected. The
   pending confirmation is consumed before execution, so a duplicate, delayed
   or replayed confirmation returns `{ ok: false, reason: 'rejected' }` without
   executing the tool again, even if the single attempt returned a tool error.
5. `cancelCall(ticket)` clears only the matching pending confirmation.
   `beginConfiguration`, `revoke` and a newer `prepareCall` immediately retire
   pending confirmations. A late confirmation after cancellation, revocation,
   configuration change or replacement is rejected. After revocation or a
   configuration switch, the host must obtain fresh publication consent and a
   fresh explicit confirmation.
6. `handle` serves `tools/list` as before but never executes a tool call:
   invalid requests keep their JSON-RPC errors, unauthorized calls return
   `Model discovery not authorized`, and otherwise it returns the fixed
   `Confirmation required` error. Fixed errors do not echo tool names,
   arguments, snapshots or secrets.

## Verification

`node crates/plinth-desktop/tools/test-mcp-confirmed-tool.mjs` runs synthetic
fixtures only. It covers the explicit one-shot path, exact tool and argument
binding, request mutation, cancellation, configuration switch, revocation,
replacement, duplicate and cloned confirmations, invalid shapes and
authorization failures. `node --test tools/test-*.mjs` in
`crates/plinth-desktop` also picks it up.

The desktop binary now wires this contract through the opt-in stdio entry in
`crates/plinth-desktop/src/mcp_stdio/`; see
[`mcp-stdio.md`](mcp-stdio.md) for client configuration, the real desktop
prompt and its cancellation/revocation behaviour.
