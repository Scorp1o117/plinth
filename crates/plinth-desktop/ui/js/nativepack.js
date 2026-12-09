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
 * Whether this card is the model the published pack really holds (issue #68): the published pack is one model's native
 * weights, so the line belongs only on that model's card. The pack's identity is matched against the card the way the
 * backend proves it (`selected_is_sc117`): the same release family and size class. The pack's repository and file name
 * name the model (`SC117/Qwen4-35B-A3B-abliterated-Basalt`, `Qwen4-35B-A3B-abliterated-NVFP4.basalt`), and the card's
 * repository and file name must name the same one: `Qwen4-35B-A3B` at about 35B parameters. A different family
 * (Qwen3, Gemma) or a different size (27B, 26B, 8B) is another model, and its card stays quiet even though Basalt
 * could convert its GGUF.
 */
export function packMatchesCard(np, card) {
  if (!np || !card) return false;
  const norm = (s) => String(s || '').toLowerCase().replace(/[^a-z0-9]+/g, ' ').trim();
  const words = (s) => norm(s).split(' ').filter(Boolean);
  // the pack's own identity: its model name without the format and quantisation tails
  const packName = words(`${np.repo || ''} ${np.file || ''}`);
  const cut = (list) => {
    const stop = ['basalt', 'nvfp4', 'gguf'];
    const i = list.findIndex((w) => stop.includes(w));
    return i >= 0 ? list.slice(0, i) : list;
  };
  const identity = cut(packName);
  const cardName = cut(words(`${card.repo || ''} ${card.files?.[card.recommended ?? 0]?.name || ''} ${card.name || ''}`));
  if (!identity.length || !cardName.length) return false;
  // the family word (qwen4) must be one of the card's words, and a size word (35b) must agree when both sides name one
  const sizes = (list) => list.filter((w) => /^\d+(\.\d+)?b$/.test(w)).map((w) => parseFloat(w));
  const packSizes = sizes(identity), cardSizes = sizes(cardName);
  const family = identity.find((w) => /^(qwen|llama|gemma|mistral|phi|deepseek|minimax|gptoss|glm)/.test(w));
  if (family && !cardName.includes(family)) return false;
  if (packSizes.length && cardSizes.length && !packSizes.some((s) => cardSizes.some((c) => Math.abs(s - c) < 1.5))) return false;
  if (typeof card.params_b === 'number' && card.params_b > 0 && packSizes.length) {
    if (!packSizes.some((s) => Math.abs(s - card.params_b) < 1.5)) return false;
  }
  // the release name beyond family and size (abliterated) belongs to the pack's model, not to every card of the family
  const release = identity.filter((w) => !/^(qwen|llama|gemma|mistral|phi|deepseek|minimax|gptoss|glm)/.test(w) && !/^\d+(\.\d+)?b$/.test(w) && !/^(a\d+b|moe|instruct|chat)$/.test(w));
  if (release.length && !release.every((w) => cardName.includes(w))) return false;
  return true;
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
  // Without an offer that proves the same weights, the line appears only on the card of the model the published pack
  // really holds (issue #68): Basalt being able to convert this GGUF does not make this card the pack's model.
  if (!same && !packMatchesCard(np, card)) return null;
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
