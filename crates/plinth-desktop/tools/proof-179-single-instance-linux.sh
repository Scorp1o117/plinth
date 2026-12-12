#!/bin/bash
# Issue #179, Linux half: two launches of the real desktop app on one throw-away profile.
#
# What this proves, in the shape of tools/proof-179-single-instance.mjs (Windows) but without a desktop: the second launch
# exits 0 by itself, the first process is still the only one, 17870 stays bound exactly once (by the first), the lock names
# the first process before and after, and a `kill -9`ed first one is recovered by the next launch (its stale lock file and
# socket file are taken over, not deleted with the profile).
#
# Needs a built desktop app: cargo build -p plinth-desktop --features custom-protocol
# Usage: PLINTH_EXE=/path/to/plinth-desktop tools/proof-179-single-instance-linux.sh
# On Windows, run it inside WSL; the profile and the runtime folder are temp folders, so the owner's own Plinth is untouched.
# Nothing here needs a display: the window itself is `tools/proof-179-single-instance.mjs` on Windows, and the surfacing half
# on Linux is checked by hand (see docs in src/single_instance.rs).
set -u

here=$(cd "$(dirname "$0")" && pwd)
exe=${PLINTH_EXE:-$here/../../../target/debug/plinth-desktop}
if [ ! -x "$exe" ]; then
  echo "no desktop app at $exe (build it with: cargo build -p plinth-desktop --features custom-protocol)" >&2
  exit 2
fi

base=$(mktemp -d "${TMPDIR:-/tmp}/plinth-179-XXXXXX")
profile=$base/profile
runtime=$base/runtime
mkdir -p "$profile" "$runtime"
chmod 700 "$runtime"
export PLINTH_DATA_DIR=$profile
export XDG_RUNTIME_DIR=$runtime

fail=0
check() { # check <what> <command...>
  local what=$1
  shift
  if "$@" >/dev/null 2>&1; then
    echo "PASS  $what"
  else
    echo "FAIL  $what"
    fail=$((fail + 1))
  fi
}

owner=
cleanup() {
  [ -n "$owner" ] && kill "$owner" 2>/dev/null
  rm -rf "$base"
}
trap cleanup EXIT

port() { ss -ltnp 2>/dev/null | grep ":17870"; }
port_pids() { port | grep -o 'pid=[0-9]*' | cut -d= -f2 | sort -u; }
processes() { pgrep -x plinth-desktop || true; }
lockfile() { echo "$runtime"/*.lock; }
lock_pid() { cat "$(lockfile)" 2>/dev/null | tr -d '[:space:]'; }

crash_files_remain() { [ -f "$(lockfile)" ] && [ -S "$runtime"/*.sock ]; }

launch() {
  setsid "$exe" > "$base/$1.log" 2>&1 &
  echo $!
}
wait_port() {
  for _ in $(seq 1 120); do
    [ -n "$(port)" ] && return 0
    sleep 0.5
  done
  return 1
}

echo "== first launch"
owner=$(launch first)
check "17870 comes up" wait_port
echo "--- ss -ltnp: $(port)"
echo "--- pgrep -x plinth-desktop: $(processes)"
check "17870 is bound once" [ "$(port | wc -l)" -eq 1 ]
check "17870 is bound by the first process" [ "$(port_pids)" = "$owner" ]
check "one plinth-desktop process" [ "$(processes)" = "$owner" ]
check "the lock file names the first process" [ "$(lock_pid)" = "$owner" ]
check "the lock file is private (0600)" [ "$(stat -c %a "$(lockfile)")" = 600 ]

echo "== second launch"
start=$(date +%s%N)
"$exe" > "$base/second.log" 2>&1
rc=$?
ms=$(( ($(date +%s%N) - start) / 1000000 ))
echo "--- second exit=$rc after ${ms}ms; stdout/stderr:"
cat "$base/second.log"
check "the second launch exits 0" [ "$rc" -eq 0 ]
check "the second launch does not wait (under 2.5 s)" [ "$ms" -lt 2500 ]
echo "--- ss -ltnp: $(port)"
check "17870 is still bound once" [ "$(port | wc -l)" -eq 1 ]
check "17870 is still the first process's" [ "$(port_pids)" = "$owner" ]
echo "--- pgrep -x plinth-desktop: $(processes)"
check "still one plinth-desktop process" [ "$(processes)" = "$owner" ]
check "the lock is untouched" [ "$(lock_pid)" = "$owner" ]

echo "== kill -9 the owner"
dead=$owner
kill -9 "$owner" 2>/dev/null
wait "$owner" 2>/dev/null
owner=
sleep 1
echo "--- 17870: $(port) (empty is right)"
echo "--- what the crash left: $(ls "$runtime")"
check "17870 is free after the crash" [ -z "$(port)" ]
check "the crash left the lock file and the socket file" crash_files_remain
check "the stale lock names the dead pid" [ "$(lock_pid)" = "$dead" ]

echo "== the launch after the crash"
owner=$(launch third)
check "17870 comes up again" wait_port
echo "--- ss -ltnp: $(port)"
check "17870 is bound once" [ "$(port | wc -l)" -eq 1 ]
check "17870 is bound by the new process" [ "$(port_pids)" = "$owner" ]
check "the new process is the only one" [ "$(processes)" = "$owner" ]
check "the lock pid was rewritten" [ "$(lock_pid)" = "$owner" ]

echo "== a second launch of that recovered owner"
start=$(date +%s%N)
"$exe" > "$base/fourth.log" 2>&1
rc=$?
ms=$(( ($(date +%s%N) - start) / 1000000 ))
echo "--- second exit=$rc after ${ms}ms"
check "the launch after the crash also folds in" [ "$rc" -eq 0 ]
check "17870 is still bound once" [ "$(port | wc -l)" -eq 1 ]

if [ "$fail" -eq 0 ]; then
  echo "== 17870 was never double-bound, and there was one Plinth throughout"
else
  echo "== $fail check(s) failed"
fi
exit "$fail"
