// Pure local state for explicit two-round BYOK Chat context selection and
// per-round preview snapshots. No Tauri, network, storage, DOM, credentials,
// local Chat store, attachments, or system messages are read or written here.
//
// A round preview is only a local snapshot. The host still owns single-send
// preparation, native confirmation, cancellation, and the actual transport.
// Any draft edit, target change, or context-selection change invalidates the
// snapshot and requires a fresh preview before it can be completed.

const PREVIOUS_HEADER = 'Previous round (selected Q&A)';
const CURRENT_HEADER = 'Current message';

function isText(value) {
  return typeof value === 'string';
}

function hasNul(value) {
  return value.includes('\0');
}

function copyRound(round) {
  return Object.freeze({
    id: round.id,
    round: round.round,
    ask: round.ask,
    answer: round.answer,
    ...(round.truncated === true ? { truncated: true } : {}),
  });
}

function roundNumberFor(selectedRound, currentNumber) {
  if (!selectedRound) return currentNumber;
  const prior = Number(selectedRound.round);
  return Number.isSafeInteger(prior) && prior > 0 ? prior + 1 : currentNumber;
}

function makePreviewText(selectedRound, draft, roundNumber) {
  if (!selectedRound) return draft;
  return (
    `${PREVIOUS_HEADER}\n` +
    `User:\n${selectedRound.ask}\n` +
    `Assistant:\n${selectedRound.answer}\n` +
    `${CURRENT_HEADER} (round ${roundNumber}):\n${draft}`
  );
}

export function createByokRoundState() {
  let targetKey = null;
  const rounds = [];
  let draft = '';
  let includePrevious = false;
  let selectedRoundId = null;
  let preview = null;
  let revision = 0;
  let nextRoundId = 1;

  function invalidateContent() {
    revision += 1;
    preview = null;
  }

  function latestRound() {
    return rounds.length ? rounds[rounds.length - 1] : null;
  }

  function selectablePrevious() {
    const previous = latestRound();
    if (!previous || targetKey === null || previous.targetKey !== targetKey) return null;
    return previous;
  }

  function publicPrevious() {
    const previous = selectablePrevious();
    return previous ? copyRound(previous) : null;
  }

  function state() {
    const previous = publicPrevious();
    const snapshots = Object.freeze(rounds.map(copyRound));
    return Object.freeze({
      targetKey,
      rounds: snapshots,
      previousRound: previous,
      draft,
      includePrevious,
      selectedRoundId,
      revision,
      roundNumber: rounds.length + 1,
      preview,
      previewText: preview ? preview.text : null,
      canPreview: targetKey !== null && draft.trim().length > 0,
      canIncludePrevious: previous !== null,
    });
  }

  function setTarget(nextTargetKey) {
    if (nextTargetKey !== null && (!isText(nextTargetKey) || !nextTargetKey.trim())) {
      throw new TypeError('invalid_target');
    }
    if (nextTargetKey === targetKey) return false;
    targetKey = nextTargetKey;
    rounds.length = 0;
    nextRoundId = 1;
    includePrevious = false;
    selectedRoundId = null;
    invalidateContent();
    return true;
  }

  function editDraft(nextDraft) {
    if (!isText(nextDraft)) throw new TypeError('invalid_draft');
    if (nextDraft === draft) return false;
    draft = nextDraft;
    invalidateContent();
    return true;
  }

  function setIncludePrevious(included, roundId = null) {
    if (typeof included !== 'boolean') throw new TypeError('invalid_selection');
    if (!included) {
      if (!includePrevious && selectedRoundId === null) return false;
      includePrevious = false;
      selectedRoundId = null;
      invalidateContent();
      return true;
    }
    const previous = selectablePrevious();
    if (!previous || roundId !== previous.id) return false;
    if (includePrevious && selectedRoundId === previous.id) return false;
    includePrevious = true;
    selectedRoundId = previous.id;
    invalidateContent();
    return true;
  }

  function previewRound() {
    if (targetKey === null) throw new Error('target_required');
    if (!draft.trim()) throw new Error('draft_empty');
    if (hasNul(draft)) throw new Error('invalid_text');
    let selected = null;
    if (includePrevious) {
      const previous = selectablePrevious();
      if (!previous || previous.id !== selectedRoundId) throw new Error('invalid_selection');
      if (hasNul(previous.ask) || hasNul(previous.answer)) throw new Error('invalid_text');
      selected = copyRound(previous);
    }
    const roundNumber = roundNumberFor(selected, rounds.length + 1);
    const text = makePreviewText(selected, draft, roundNumber);
    const snapshot = Object.freeze({
      roundNumber,
      targetKey,
      selectedRoundId: selected ? selected.id : null,
      selectedRound: selected,
      includesPrevious: selected !== null,
      draft,
      revision,
      text,
    });
    preview = snapshot;
    return snapshot;
  }

  function isCurrentPreview(snapshot) {
    return Boolean(
      snapshot &&
      preview === snapshot &&
      snapshot.revision === revision &&
      snapshot.targetKey === targetKey &&
      snapshot.draft === draft &&
      snapshot.selectedRoundId === selectedRoundId &&
      snapshot.includesPrevious === includePrevious,
    );
  }

  function completeRound(snapshot, answer, truncated = false) {
    if (!isText(answer)) throw new TypeError('invalid_answer');
    if (!isCurrentPreview(snapshot)) throw new Error('stale_preview');
    if (hasNul(answer)) throw new Error('invalid_text');
    const round = Object.freeze({
      id: `round-${nextRoundId}`,
      round: rounds.length + 1,
      ask: snapshot.draft,
      answer,
      targetKey,
      ...(truncated === true ? { truncated: true } : {}),
    });
    nextRoundId += 1;
    rounds.push(round);
    draft = '';
    includePrevious = false;
    selectedRoundId = null;
    preview = null;
    revision += 1;
    return copyRound(round);
  }

  function invalidatePreview() {
    if (preview === null) return false;
    preview = null;
    revision += 1;
    return true;
  }

  function reset() {
    targetKey = null;
    rounds.length = 0;
    draft = '';
    includePrevious = false;
    selectedRoundId = null;
    preview = null;
    revision += 1;
    nextRoundId = 1;
  }

  return {
    get state() {
      return state();
    },
    setTarget,
    editDraft,
    setIncludePrevious,
    previewRound,
    isCurrentPreview,
    completeRound,
    invalidatePreview,
    reset,
  };
}
