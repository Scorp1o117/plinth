# Runs cargo with this machine's toolchain, from any shell.
#
# Why this exists: the Rust toolchain and the MSVC/SDK that the link step needs live outside the
# user's PATH on this machine (scripts/msvc-env.ps1 sets them up, and a shell may also refuse to
# run that script under its execution policy). This wrapper does the same setup and forwards every
# argument, so `scripts\cargo.cmd test -p plinth-runtime --lib` works from cmd, PowerShell, bash
# and an agent's shell.
#
#   .\scripts\cargo.cmd build
#   .\scripts\cargo.cmd test -p plinth-engines --lib
#   .\scripts\cargo.cmd check -p plinth-desktop
#
# A shell that already has the environment (a normal `cargo` works) does not need it.
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\msvc-env.ps1"
& cargo @args
exit $LASTEXITCODE
