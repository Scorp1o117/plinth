# Read-only MCP model discovery host contract

The desktop library in `crates/plinth-desktop/lib/mcp-list-models.mjs` handles
decoded requests after initialization. No Pi or plugin host in this tree
owns a caller session, obtains consent to publish specific model IDs to
that caller, or delivers configuration and revocation events to this library.

## Existing signals and their scope

- Desktop `ui/js/api.js` emits `byokChanges` before a save or deletion and
  again in `finally`, even on failure. `ui/js/screens/chat.js` invalidates
  the external Chat target. This event carries no caller or publication grant.
- `ui/js/external-model-preview.mjs` can subscribe to changes and revoke a
  candidate selection. `ui/js/external-models.mjs` prepares a new preview
  and checks the saved target around a host-supplied list request. Confirming
  a refresh lets the user inspect candidates. It does not approve sharing them.
- `scripts/plugin_market/link.py` confirms import or revokes a local engine
  reference. Catalog withdrawal in `private_catalog.py` changes availability
  separately. Neither action supplies an MCP session or an ID allowlist.
  The Pi reference in `tools/engine-package/README.md` describes the caller's
  responsibility for import and removal.

## Required handoff

1. The trusted host owns one `createConfiguredModelDiscovery()` instance per
   caller session. Expose only `handle` to that caller. Keep configuration
   identity, consent and snapshot acquisition under host control.
2. Before any asynchronous work on a switch, refresh, rebind or rollback,
   call `beginConfiguration(profile, source)` with nonblank host identifiers.
   Keep the returned object as the generation for this attempt, even when
   the labels are unchanged. A failed refresh leaves discovery unavailable.
3. Pass the original generation and decoded model snapshot to
   `acceptSnapshot(generation, snapshot)`. Discard a null return without
   disturbing a newer attempt. Never substitute the latest generation for
   one captured by an older request.
4. Only after explicit permission for this caller, selection and exact IDs,
   invoke the returned one-shot callback with `generation`, the matching
   `source`, `authorized: true` and `publicIds` as a Set of approved IDs.
   Never derive consent from the list, a binding, Chat selection or request
   metadata. An unknown modality leaves the approved ID without capability
   claims.
5. Immediately call `revoke()` when consent ends, a binding becomes invalid
   or the session closes. Clear pending consent on cancellation. A delayed
   denial or stale callback must never revoke or authorize a newer selection.
   A new attempt requires a fresh generation and explicit approval.

The adapter tests in `crates/plinth-desktop/tools/test-mcp-list-models.mjs`
cover same-name profiles, rebinds and delayed responses. A future host must
also demonstrate that its real switch, refresh and revocation events reach
these boundaries before pending work can publish a result.

Explicit confirmation and single execution for the first built-in tool,
`plinth_list_models`, are specified separately in
[`mcp-confirmed-tool.md`](mcp-confirmed-tool.md). That execution gate keeps this
publication consent and adds exact tool and argument binding, cancellation,
revocation and duplicate-execution refusal.
