// Version rules shared by make-latest-json.mjs and its tests.
// The updater (tauri-plugin-updater) compares versions as semver 2.0: 0.1.0-rc.4 < 0.1.0-rc.5 < 0.1.0.
// scripts/release-build.ps1 uses the same pattern for -Version (tools/test-release-build.ps1 checks that the two agree).
// Accepted: MAJOR.MINOR.PATCH with an optional -prerelease. Not accepted: a leading "v", leading zeros, build metadata (+x), because the
// updater ignores metadata when it compares, which would make two different builds look equal. MAJOR, MINOR and PATCH stay under 65536,
// because the NSIS installer writes them into the Windows file version.

export const SEMVER = /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-((?:0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*))*))?$/;

/** Parsed version, or null when `v` is not an accepted version. */
export function parseVersion(v) {
  if (typeof v !== 'string' || v.length > 64) return null;
  const m = SEMVER.exec(v);
  if (!m) return null;
  const [major, minor, patch] = [m[1], m[2], m[3]].map(Number);
  if (major > 65535 || minor > 65535 || patch > 65535) return null;
  return { major, minor, patch, pre: m[4] ? m[4].split('.') : [], text: v };
}

/** Why `v` is refused, or '' when it is fine. */
export function versionProblem(v) {
  if (typeof v !== 'string' || !v) return 'the version is empty';
  if (/^v/i.test(v)) return `"${v}" starts with "v"; give the version without it (the tag adds the "v")`;
  if (v.includes('+')) return `"${v}" has build metadata (+...); the updater ignores it when comparing, so it is not allowed`;
  if (!parseVersion(v)) return `"${v}" is not a version like 0.1.0 or 0.1.0-rc.5 (semver, numbers up to 65535, no leading zeros)`;
  return '';
}

/** Semver precedence: negative when a < b, 0 when equal, positive when a > b. Throws on a bad version. */
export function compareVersions(a, b) {
  const [x, y] = [parseVersion(a), parseVersion(b)];
  if (!x || !y) throw new Error(`cannot compare "${a}" with "${b}"`);
  for (const k of ['major', 'minor', 'patch']) if (x[k] !== y[k]) return x[k] < y[k] ? -1 : 1;
  if (!x.pre.length || !y.pre.length) return x.pre.length === y.pre.length ? 0 : x.pre.length ? -1 : 1; // a release is above its pre-releases
  for (let i = 0; i < Math.max(x.pre.length, y.pre.length); i++) {
    const [p, q] = [x.pre[i], y.pre[i]];
    if (p === undefined) return -1;
    if (q === undefined) return 1;
    const [pn, qn] = [/^[0-9]+$/.test(p), /^[0-9]+$/.test(q)];
    if (pn && qn) { if (Number(p) !== Number(q)) return Number(p) < Number(q) ? -1 : 1; }
    else if (pn !== qn) return pn ? -1 : 1; // numbers sort below words
    else if (p !== q) return p < q ? -1 : 1;
  }
  return 0;
}

/** The version a setup file name carries, from <productName>_<version>_x64-setup.exe; null when the name does not fit. */
export function versionFromInstallerName(fileName, productName = 'Plinth') {
  const esc = productName.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const m = new RegExp(`^${esc}_(.+)_x64-setup\\.exe$`).exec(fileName);
  return m ? m[1] : null;
}
