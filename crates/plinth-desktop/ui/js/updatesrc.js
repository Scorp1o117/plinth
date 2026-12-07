// What the Updates card shows in its address field.
// The saved setting wins. When it is empty, the address this build was configured with (release-config.env, read by
// build.rs into release.rs) is still the source: show it as the placeholder instead of "no update source". Only a build
// with neither says that there is no source. Kept separate from the DOM so the two cases can be tested without a webview.
export function updateAddressField(setting, update, noSourceText) {
  const own = String(setting ?? '').trim();
  const build = String(update?.endpoint ?? '').trim();
  const source = own || build;
  return {
    value: own,
    source,
    placeholder: source || noSourceText,
    fromBuild: !own && !!source,
  };
}
