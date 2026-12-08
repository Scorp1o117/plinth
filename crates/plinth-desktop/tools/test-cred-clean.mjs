// Unit-level check of the throw-away credential filter the install proofs clean up with (issue #36, point 4).
//
// It needs no install and touches no real credential: it tests the rule only. tools/cred-clean.ps1 applies the same
// rule before it deletes anything (see its header); tools/cred-clean.mjs also checks every target the script
// reports back. Run: node tools/test-cred-clean.mjs
import { PROOF_CRED_PREFIX, isProofCredentialTarget, proofCredentialPrefixProblem } from './cred-clean.mjs';

const results = [];
const check = (name, ok, detail = '') => { results.push({ name, ok, detail }); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  -- ' + detail : ''}`); };

// ---- the prefix a proof may use
check('the 0.1.0 proof prefix is a proof prefix', proofCredentialPrefixProblem(PROOF_CRED_PREFIX) === '');
check('another proof prefix (rc3, rc4) is a proof prefix', ['Plinth/test-rc3-install', 'Plinth/test-rc4-install', 'Plinth/test-1', 'Plinth/test-a_b.c-d'].every((p) => proofCredentialPrefixProblem(p) === ''));
check("the app's own prefix is refused, so a clean-up can never delete the owner's entries", proofCredentialPrefixProblem('Plinth') !== '');
check('an empty, missing or non-string prefix is refused', [['', 'empty'], [undefined, 'undefined'], [null, 'null'], [42, 'number']].every(([p]) => proofCredentialPrefixProblem(p) !== ''));
check('a prefix that only looks like one is refused', ['Plinth/test-', 'Plinth/test-/../', 'Plinth/TEST-x', 'Other/test-x', 'Plinth/secret', 'Plinth/test-x/y'].every((p) => proofCredentialPrefixProblem(p) !== ''), 'Plinth/test-, Plinth/test-/../, Plinth/TEST-x, Other/test-x, Plinth/secret, Plinth/test-x/y');

// ---- the targets under it
const prefix = PROOF_CRED_PREFIX;
const allowed = [
  `${prefix}/secret/hf_token`,
  `${prefix}/secret/local_management_token`, // the name the walk left behind before this fix
  `${prefix}/secret/remote_management_key`,
  `${prefix}/secret/remote_revoke`,
  `${prefix}/something_else`,                // any path under the prefix
  prefix,                                    // the prefix itself
];
for (const t of allowed) check(`deletes ${t}`, isProofCredentialTarget(t, prefix) === true);
const refused = [
  'Plinth/secret/hf_token',                  // the app's real entry
  'Plinth/secret/local_management_token',    // the app's real entry
  'Plinth',                                  // the app's prefix
  `${prefix}-2/secret/hf_token`,             // a longer prefix that merely starts the same way
  `${prefix}X`,                              // no separator: not under the prefix
  'plinth/test-010-install/secret/hf_token', // the Credential Manager is case-insensitive; the rule is not, so a lowercase name never matches
  '/Plinth/test-010-install/secret/hf_token',
  'Plinth/test-010-install2/secret/hf_token',
  '',
];
for (const t of refused) check(`refuses ${t === '' ? '(empty)' : t}`, isProofCredentialTarget(t, prefix) === false);

// ---- and the same rule when the caller passes a prefix that is not a proof's
check("refuses everything when the prefix is the app's own Plinth/", ['Plinth/secret/hf_token', 'Plinth/x'].every((t) => isProofCredentialTarget(t, 'Plinth') === false));
check('refuses everything when the prefix is empty', [prefix, `${prefix}/secret/hf_token`, 'Plinth'].every((t) => isProofCredentialTarget(t, '') === false));
check('refuses a target of another proof prefix', [isProofCredentialTarget(`${prefix}/secret/hf_token`, 'Plinth/test-rc3-install') === false, isProofCredentialTarget('Plinth/test-rc3-install/secret/hf_token', prefix) === false].every(Boolean));
check('refuses non-string targets', [undefined, null, 42, {}].every((t) => isProofCredentialTarget(t, prefix) === false));

const failed = results.filter((x) => !x.ok);
console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
process.exit(failed.length ? 1 : 0);
