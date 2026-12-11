// Speculative decoding (issue #163): the words the engines take, the MTP draft files this PC holds for a model, and
// how the choice is saved so it survives a restart.
//
// The choices themselves are in plinth-engines' `Drafting` (`off` | `auto` | `mtp`); an empty value is Plinth's
// default, which is `auto`: the engine drafts with the model's own MTP layers when the file has them, and passes
// nothing when it does not.
import { S } from './store.js';
import { api } from './api.js';

/** The choices, in the order the screens offer them: the default first (empty = auto), then the two explicit ones. */
export const DRAFTING = ['', 'mtp', 'off'];

/** The MTP draft files the library holds for this model: `[{ id, name, size_gb }]`, one per file, deduplicated.
 *  They are the entry's `mtp_draft` (the component the import recorded) and any file the listing marks `draft`. */
export function draftFiles(library, repo, revision) {
  const out = [];
  const add = (id, name, size) => {
    if (!id || !name || out.some((f) => f.id.toLowerCase() === String(id).toLowerCase())) return;
    out.push({ id, name, size_gb: Number(size) || 0 });
  };
  for (const l of Array.isArray(library) ? library : []) {
    if (!l || l.repo !== repo) continue;
    // A pinned selection reads the entry of its commit; an unpinned one reads the entry that has none.
    if ((revision ? l.revision !== revision : l.revision)) continue;
    if (l.mtp_draft && l.mtp_draft_id) add(l.mtp_draft_id, l.mtp_draft, l.mtp_draft_size_gb);
    for (const f of Array.isArray(l.files) ? l.files : []) if (f?.kind === 'draft') add(f.id, f.name, f.size_gb);
  }
  return out;
}

/**
 * What the choice will do, as a catalog key and its parameters. `info` is the answer of the backend's
 * `model_mtp_info` (`{ model_mtp, mtp_layers }`), or null while it is being read.
 */
export function draftState(engine, drafting, fileId, info) {
  const mode = drafting || 'auto';
  if (engine === 'polystrata') {
    return mode === 'off' ? { key: 'drafting.poly_off' } : mode === 'mtp' ? { key: 'drafting.poly_mtp' } : { key: 'drafting.poly_auto' };
  }
  if (engine !== 'llama_cpp') return { key: 'drafting.unsupported' };
  if (fileId) return { key: 'drafting.llama_file', params: { name: String(fileId).split('/').pop() } };
  if (mode === 'off') return { key: 'drafting.llama_off' };
  if (mode === 'mtp') return { key: 'drafting.llama_mtp' };
  // `undefined` means nobody has read the file's header yet (the Prepare page, before a download)
  if (info === undefined) return { key: 'drafting.llama_after_download' };
  if (!info) return { key: 'drafting.llama_reading' };
  return info.model_mtp
    ? { key: 'drafting.llama_auto_mtp', params: { n: info.mtp_layers || 1 } }
    : { key: 'drafting.llama_auto_none' };
}

/** The presets with this model file's drafting choice replaced. Pure, so a test can pin what is written. */
export function withDraftChoice(presets, repo, file, patch) {
  const all = { ...(presets || {}) };
  all[repo] = { ...(all[repo] || {}) };
  all[repo][file] = { ...(all[repo][file] || {}), ...patch };
  return all;
}

/** Saves the choice where the Parameters screen keeps its values (desktop-ui.json), so it is the next start's. */
export async function saveDraftChoice(repo, file, patch) {
  const presets = withDraftChoice(S.settings?.presets, repo, file, patch);
  const s = await api.setSettings({ presets });
  if (s && typeof s === 'object') S.settings = { ...S.settings, ...s };
  return presets;
}

/** The choice saved for a model file: `{ drafting, draft_file }`, both '' when the person set nothing. */
export function savedDrafting(settings, repo, file) {
  const p = settings?.presets?.[repo]?.[file] || {};
  return { drafting: typeof p.drafting === 'string' ? p.drafting : '', draft_file: typeof p.draft_file === 'string' ? p.draft_file : '' };
}
