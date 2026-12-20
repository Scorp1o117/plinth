// Only explicit startup choices become host options. Voice names are opaque
// request identifiers, not speaker numbers or extra command-line arguments.
export function speechHostOptions(name, sid) {
  const options = {};
  if (name !== '') {
    if (!name.trim() || [...name].length > 256 || /\p{Cc}/u.test(name)) return null;
    options.tts_voice = name;
  }
  if (sid !== '') {
    if (!/^[0-9]+$/.test(sid) || Number(sid) > 2147483647) return null;
    options.tts_sid = Number(sid);
  }
  return options;
}
