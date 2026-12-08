// The native Basalt pack on a model card (UI only): what Plinth already knows about the pack of a model, as plain card fields.
//
// Basalt reads its own `.basalt` pack as it is; a GGUF has to be converted into a pack first, and that converted pack is slower
// (every plan of a GGUF on Basalt says so). The prepare screen offers the published pack next to such a GGUF (the plan's
// `q4.native_pack`), but a person looking at the model card could not see any of it. This module decides what the card says, from
// what the app already holds: the engine list's `native_pack` (the published pack, read once at start), the model library, and the
// offer of a plan the prepare screen has already made. No DOM and no imports, so tools/test-model-card-pack.mjs can test the
// decisions the way the update card's fields are tested, without a window.

/** The published native Basalt pack Plinth knows of, from the basalt row of the engine list, or null. */
export const publishedPack = (engines) => {
  const np = engines?.find?.((e) => e.id === 'basalt')?.native_pack;
  return np && np.known ? np : null;
};

/** The pack as a model of the library, when it is already here: { repo, file, size_gb }, else null. */
export function packInLibrary(library, np) {
  const wanted = np?.file ? np.file.split('/').pop().toLowerCase() : '';
  for (const l of library || []) {
    for (const f of l?.files || []) {
      const name = String(f.name || '');
      if (!/\.basalt$/i.test(name)) continue;
      if (wanted && name.split('/').pop().toLowerCase() !== wanted) continue;
      return { repo: l.repo, file: name, size_gb: f.size_gb };
    }
  }
  return null;
}

/**
 * What a card says about the native pack, or null when it stays quiet.
 * `card` is a Hub or library card, `engines` the engine list (S.engines), `library` the model library (S.library), and `offer` the
 * plan's `q4.native_pack` when the prepare screen has already made a plan for this model (null when it has not).
 * Returns { kind: 'ready' | 'same' | 'hint', bytes, action: 'pack-use' | 'pack-see', repo, file }.
 */
export function packLine({ card, engines, library, offer } = {}) {
  const f = card?.files?.[card.recommended ?? 0];
  if (!f) return null;
  // the pack itself is not offered next to itself, and a card no engine would convert has nothing to convert
  if (/\.basalt$/i.test(String(f.name || ''))) return null;
  if (!(card.engines || []).includes('basalt')) return null;
  const np = publishedPack(engines);
  if (!np) return null;
  // the offer says plainly when the pack holds another model: that is not this card's business
  if (offer && offer.same_model !== true) return null;
  const same = offer?.same_model === true;
  const here = packInLibrary(library, np);
  // before this model's own files are in the library no plan can be made, so the entry would lead nowhere
  if (!here && !(library || []).some((l) => l.repo === card.repo)) return null;
  // what the pack costs: the library's own figure when it is here, else what the offer or the published pack says
  const bytes = (here ? Math.round((here.size_gb || 0) * 1e9) : 0) || offer?.size_bytes || np.size_bytes || 0;
  if (!bytes) return null;
  // Only a pack the offer proves to hold these same weights is offered as the thing to run. Without that proof the line points at
  // the prepare screen's offer, which says plainly whether the pack is these weights or another model.
  const mine = same && here;
  return {
    kind: same ? (mine ? 'ready' : 'same') : 'hint',
    bytes,
    action: mine ? 'pack-use' : 'pack-see',
    repo: mine ? here.repo : card.repo,
    file: mine ? here.file : f.name,
  };
}
