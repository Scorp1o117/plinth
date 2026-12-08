// Deletes the Windows Credential Manager entries an install proof created, on every way out (issue #36, point 4).
//
// What was wrong: the install proofs cleaned up through `cmdkey /delete:` with a hand-written list of names, once, at
// the end of the happy path. The app also stores `local_management_token`, which was not on the list, and a run
// that failed or was stopped with Ctrl+C never reached the clean-up at all, so throw-away entries stayed in the
// owner's Credential Manager. The same calls the app uses for its secrets are used here
// (crates/plinth-runtime/src/secrets.rs: CredEnumerateW / CredDeleteW with CRED_TYPE_GENERIC), through
// tools/cred-clean.ps1, so what is removed is exactly what the app writes and what a run left behind.
//
// Only a proof's own prefix is ever touched: `Plinth/test-<name>`. The app's real entries live under `Plinth/`
// (without `test-`), and this module refuses that prefix and every target outside it.
//
// Usage, at the top of a proof (before anything else runs):
//   const cleanupCredentials = armProofCredentialCleanup(PROOF_CRED_PREFIX, { name: 'proof-install-0.1.0' });
//   ...
//   cleanupCredentials();          // the normal end of the run; safe to call again
//
// The unit-level check of the filter is tools/test-cred-clean.mjs (it needs no install).
import { execFileSync, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

/** The prefix of the 0.1.x installer proof. Every target it creates is `<prefix>/secret/<name>`. */
export const PROOF_CRED_PREFIX = 'Plinth/test-010-install';

const SCRIPT = fileURLToPath(new URL('./cred-clean.ps1', import.meta.url));
// PowerShell 7 when present, as the proofs do; Windows PowerShell 5.1 otherwise.
const PS = spawnSync('pwsh', ['-NoProfile', '-Command', '1'], { stdio: 'ignore', windowsHide: true }).status === 0 ? 'pwsh' : 'powershell';

/**
 * The rule, in one place (tools/cred-clean.ps1 applies the same one before it deletes): a prefix is a proof's own
 * only when it is `Plinth/test-<name>`, and a target belongs to it only when it is the prefix itself or a path
 * under it. `Plinth/test-010-install-2` is another prefix, `Plinth/secret/hf_token` is the app's.
 */
export function isProofCredentialTarget(target, prefix = PROOF_CRED_PREFIX) {
  if (typeof target !== 'string' || typeof prefix !== 'string') return false;
  if (proofCredentialPrefixProblem(prefix)) return false;
  if (!target.startsWith(prefix)) return false;
  const rest = target.slice(prefix.length);
  return rest === '' || rest.startsWith('/');
}

/** Empty string when `prefix` may be used, else the reason it may not. */
export function proofCredentialPrefixProblem(prefix) {
  if (typeof prefix !== 'string' || !prefix) return 'the prefix is empty';
  if (!/^Plinth\/test-[A-Za-z0-9._-]+$/.test(prefix)) return `"${prefix}" is not a proof's own prefix (Plinth/test-<name>); the app's Plinth/ entries are never touched`;
  return '';
}

const run = (prefix, mode) => {
  const problem = proofCredentialPrefixProblem(prefix);
  if (problem) throw new Error(`cred-clean: ${problem}`);
  const out = execFileSync(PS, ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', SCRIPT, '-Prefix', prefix, mode], { encoding: 'utf8', windowsHide: true }).trim();
  const targets = JSON.parse(out || '[]');
  // The script applies the same filter; this is the proof's own check on what it reports back.
  for (const t of targets) {
    if (!isProofCredentialTarget(t, prefix)) throw new Error(`cred-clean: the script reported a target outside ${prefix}: ${t}`);
  }
  return targets;
};

/** The targets under `prefix` that exist now. Throws when the Credential Manager cannot be read. */
export function listProofCredentials(prefix = PROOF_CRED_PREFIX) {
  return run(prefix, '-List');
}

/** Deletes every target under `prefix` and returns the ones that were deleted. */
export function deleteProofCredentials(prefix = PROOF_CRED_PREFIX) {
  return run(prefix, '-Delete');
}

/**
 * Deletes the proof's credentials now and arms the same deletion for every other way out: the normal end of the
 * script, `process.exit`, a thrown error, and Ctrl+C or a termination request (a real console Ctrl+C reaches the
 * `SIGINT` handler; `kill('SIGINT')` on Windows ends the process without running it, which is the one way out no
 * code can cover). Returns the clean-up function; calling it again after it has run deletes nothing.
 */
export function armProofCredentialCleanup(prefix = PROOF_CRED_PREFIX, { name = 'proof', log = (m) => console.log(m) } = {}) {
  const problem = proofCredentialPrefixProblem(prefix);
  if (problem) throw new Error(`cred-clean: ${problem}`);

  // Deleting what is already gone deletes nothing, so the proof's own last line and the exit hook can both run.
  const cleanup = ({ quiet = false } = {}) => {
    let deleted = [];
    try {
      deleted = deleteProofCredentials(prefix);
    } catch (e) {
      if (!quiet) log(`clean-up: could not delete the throw-away credentials under ${prefix}: ${String(e.message || e).split('\n')[0]}`);
      return deleted;
    }
    if (deleted.length && !quiet) log(`clean-up: deleted ${deleted.length} throw-away credential${deleted.length === 1 ? '' : 's'} under ${prefix}: ${deleted.join(', ')}`);
    return deleted;
  };

  process.on('exit', () => { cleanup(); });
  process.on('SIGINT', () => { cleanup(); process.exit(130); });
  process.on('SIGTERM', () => { cleanup(); process.exit(143); });
  process.on('uncaughtException', (e) => { cleanup(); console.error(`${name}: ${e && e.stack ? e.stack : e}`); process.exit(1); });
  process.on('unhandledRejection', (e) => { cleanup(); console.error(`${name}: ${e && e.stack ? e.stack : e}`); process.exit(1); });

  return cleanup;
}
