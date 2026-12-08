// Refuses to start an install proof when Plinth is already installed for this Windows user (issue #36, point 1).
//
// Why this exists: every `proof-install-*.mjs` installs the built setup for real. The setup's uninstall entry
// (`HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Plinth`), its `Plinth` shortcuts and its default
// install folder are per user, not per `/D=<folder>`: a run replaces the Plinth the machine already had, and the
// proof holds no snapshot of the registry values, the shortcuts or the program folder, so it cannot put that
// installation back. On a maintainer machine that silently replaces the app under test with a throw-away copy;
// on a machine that had a released version it leaves the shortcuts and the uninstall entry pointing at a folder
// that is deleted at the end of the run.
//
// So the proof asks first and stops with one line: such a run belongs in Windows Sandbox or a clean VM. The
// check reads (never writes) four things the installer writes, and stops when any of them is there:
//   - the per-user (or per-machine) uninstall entry, with its version,
//   - the install folder the setup defaults to (`%LOCALAPPDATA%\Programs\Plinth`),
//   - the install location the installer records under `HKCU\Software\SC117\Plinth`,
//   - the Start menu shortcut and the desktop shortcut.
// When the check itself fails (no PowerShell, a policy that forbids reading the registry), the proof stops as
// well: a proof that cannot tell whether Plinth is installed must not install over it.
//
// Usage:
//   import { refuseWhenPlinthInstalled } from './installed-guard.mjs';
//   refuseWhenPlinthInstalled('proof-install-0.1.0');   // before anything else runs
import { execFileSync, spawnSync } from 'node:child_process';

const PS = spawnSync('pwsh', ['-NoProfile', '-Command', '1'], { stdio: 'ignore', windowsHide: true }).status === 0 ? 'pwsh' : 'powershell';

// One PowerShell call: the registry values and the files, as JSON. Nothing is written.
const PROBE = `
$ErrorActionPreference = 'Stop'
$uninstallKeys = @(
  'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Plinth',
  'HKLM:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Plinth'
)
$entries = @()
foreach ($k in $uninstallKeys) {
  if (Test-Path $k) {
    $p = Get-ItemProperty $k
    $entries += [pscustomobject]@{ key = $k; version = [string]$p.DisplayVersion; install = [string]$p.InstallLocation }
  }
}
$record = ''
$recordKey = 'HKCU:\\Software\\SC117\\Plinth'
if (Test-Path $recordKey) { $record = [string](Get-Item $recordKey).GetValue('', $null) }
$dirs = @("$env:LOCALAPPDATA\\Programs\\Plinth", "$env:ProgramFiles\\Plinth")
$links = @(
  "$env:APPDATA\\Microsoft\\Windows\\Start Menu\\Programs\\Plinth.lnk",
  "$env:APPDATA\\Microsoft\\Windows\\Start Menu\\Programs\\Plinth\\Plinth.lnk",
  "$env:USERPROFILE\\Desktop\\Plinth.lnk"
)
[pscustomobject]@{
  uninstall = @($entries)
  record = $record
  dirs = @($dirs | Where-Object { Test-Path $_ })
  links = @($links | Where-Object { Test-Path $_ })
} | ConvertTo-Json -Depth 4 -Compress
`;

/**
 * What on this machine says Plinth is installed, as short readable strings (empty when nothing does).
 * Throws when the question cannot be answered.
 */
export function findPlinthInstalls({ ps = PS } = {}) {
  const raw = execFileSync(ps, ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-Command', PROBE], { encoding: 'utf8', windowsHide: true }).trim();
  const found = JSON.parse(raw);
  const tracks = [];
  for (const e of found.uninstall || []) {
    const where = e.key.startsWith('HKLM') ? 'the all-users uninstall entry' : 'the uninstall entry';
    tracks.push(`${where} (${e.version || 'no version recorded'}${e.install ? `, ${String(e.install).replace(/^"|"$/g, '')}` : ''})`);
  }
  if (found.record) tracks.push(`the install location the installer recorded (${found.record})`);
  for (const d of found.dirs || []) tracks.push(`the install folder ${d}`);
  for (const l of found.links || []) tracks.push(`the shortcut ${l}`);
  return tracks;
}

/**
 * Prints one line and exits non-zero when Plinth is installed, so the proof never installs over it.
 * `name` is the proof's file name, used as the message prefix.
 */
export function refuseWhenPlinthInstalled(name, { ps = PS, exit = (code) => process.exit(code) } = {}) {
  let tracks;
  try {
    tracks = findPlinthInstalls({ ps });
  } catch (e) {
    console.error(`${name}: cannot tell whether Plinth is installed for this user (${String(e.message || e).split('\n')[0]}), so this proof will not install over it. Run it in Windows Sandbox or a clean VM instead. Nothing was changed.`);
    exit(3);
    return;
  }
  if (!tracks.length) return;
  const shown = tracks.slice(0, 3).join('; ') + (tracks.length > 3 ? `; and ${tracks.length - 3} more` : '');
  console.error(`${name}: Plinth is already installed for this user (${shown}), so this proof would replace that installation and cannot put it back. Run it in Windows Sandbox or a clean VM instead. Nothing was changed.`);
  exit(3);
}
