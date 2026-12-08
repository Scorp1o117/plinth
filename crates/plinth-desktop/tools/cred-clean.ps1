# Lists or deletes the Windows Credential Manager entries an install proof created: every target under the
# proof's own throw-away prefix, and nothing else.
#
# The install proofs used `cmdkey /list` and `cmdkey /delete:` and a hand-written list of names, so a name the app
# later (`local_management_token`, issue #36 point 4) stayed behind, and a run that failed or was interrupted
# never reached its clean-up at all. This uses the same calls the app uses for its secrets
# (crates/plinth-runtime/src/secrets.rs: CredEnumerateW / CredDeleteW with CRED_TYPE_GENERIC), so what it sees and
# removes is exactly what the app writes.
#
# Only a proof's own prefix is accepted: `Plinth/test-<name>`. `Plinth/` itself, and every target that is not
# under the prefix, is never read or deleted.
#
# Usage: pwsh -NoProfile -File tools/cred-clean.ps1 -Prefix Plinth/test-010-install [-List | -Delete]
# Prints a JSON array of the targets (found, or deleted). Nothing else goes to stdout.
param(
  [Parameter(Mandatory)][string]$Prefix,
  [switch]$List,
  [switch]$Delete
)
$ErrorActionPreference = 'Stop'

# The same rule as tools/cred-clean.mjs (isProofCredentialTarget): the app's own `Plinth/` entries are never targets.
if ($Prefix -notmatch '^Plinth/test-[A-Za-z0-9._-]+$') {
  throw "cred-clean: refusing the prefix '$Prefix': only a proof's own prefix (Plinth/test-<name>) is accepted, never Plinth/ itself"
}
if (-not $List -and -not $Delete) { throw 'cred-clean: pass -List or -Delete' }

Add-Type -Namespace PlinthProof -Name CredNative -MemberDefinition @'
[DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
public static extern bool CredEnumerateW(string filter, int flags, out int count, out IntPtr credentials);
[DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
public static extern bool CredDeleteW(string target, int type, int flags);
[DllImport("advapi32.dll")]
public static extern void CredFree(IntPtr buffer);
'@

$CRED_TYPE_GENERIC = 1
$ERROR_NOT_FOUND = 1168

# The target names under `$Prefix` (the filter is a wildcard; the equality/segment check below is what decides).
$count = 0
$buffer = [IntPtr]::Zero
$targets = @()
if ([PlinthProof.CredNative]::CredEnumerateW("$Prefix*", 0, [ref]$count, [ref]$buffer)) {
  try {
    for ($i = 0; $i -lt $count; $i++) {
      $credential = [Runtime.InteropServices.Marshal]::ReadIntPtr($buffer, $i * [IntPtr]::Size)
      # CREDENTIALW.TargetName is the third field: DWORD Flags, DWORD Type, LPWSTR TargetName (offset 8, both bitnesses)
      $namePointer = [Runtime.InteropServices.Marshal]::ReadIntPtr($credential, 8)
      $targets += [Runtime.InteropServices.Marshal]::PtrToStringUni($namePointer)
    }
  } finally {
    [PlinthProof.CredNative]::CredFree($buffer) | Out-Null
  }
} elseif ([Runtime.InteropServices.Marshal]::GetLastWin32Error() -ne $ERROR_NOT_FOUND) {
  throw "cred-clean: CredEnumerateW failed with $([Runtime.InteropServices.Marshal]::GetLastWin32Error())"
}

# Under the prefix means the prefix itself or a path under it, never a longer name that merely starts the same way
# (`Plinth/test-010-install-2` is another proof's prefix).
$targets = @($targets | Where-Object { $_ -eq $Prefix -or $_.StartsWith("$Prefix/") })

if ($Delete) {
  $deleted = @()
  foreach ($t in $targets) {
    if ([PlinthProof.CredNative]::CredDeleteW($t, $CRED_TYPE_GENERIC, 0)) {
      $deleted += $t
    } elseif ([Runtime.InteropServices.Marshal]::GetLastWin32Error() -ne $ERROR_NOT_FOUND) {
      throw "cred-clean: CredDeleteW failed for '$t' with $([Runtime.InteropServices.Marshal]::GetLastWin32Error())"
    }
  }
  $targets = $deleted
}

ConvertTo-Json -Compress -InputObject @($targets)
