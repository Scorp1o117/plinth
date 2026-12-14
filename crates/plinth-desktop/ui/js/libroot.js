// One model library, however its folder is spelled. The backend resolves a root (`resolved_display`: a junction and its
// target, an 8.3 name, another case and a trailing separator all name one folder), so the pages compare what the backend
// resolved and never the spelling a root happens to be stored under or sent with. Kept in one module so the downloads
// rows and the store's task binding cannot drift apart (review of #274, R3).

/** The comparison key of a root: no trailing separator, one separator kind, and a Windows path compared case-insensitively. */
export const libraryKey = (p) => {
  const s = String(p || '').trim().replace(/[\\/]+$/, '').replaceAll('/', '\\');
  return /^[a-z]:\\/i.test(s) || s.startsWith('\\\\') ? s.toLowerCase() : s;
};

/** Whether two roots name the same folder. An empty root names nothing, so it equals nothing. */
export const sameLibrary = (a, b) => {
  const k = libraryKey(a);
  return k !== '' && k === libraryKey(b);
};
