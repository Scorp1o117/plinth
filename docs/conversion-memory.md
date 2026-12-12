# Memory and process limits of a conversion

Every program Plinth starts to convert a model (the Python converter and its helper scripts, and Plinth's own requantize and
drafter steps for Basalt) runs inside a Windows Job Object with memory limits. This page is the contract: what is limited, from
which moment, and what happens when a limit cannot be applied. The code is `crates/plinth-engines/src/job.rs` (the job),
`convert.rs` (the steps) and `native_step.rs` (Plinth's own heavy steps); a start can also not be left waiting on a Windows
dialog, which is `crates/plinth-runtime/src/dialogs.rs`.

## The budget

| Limit | Value | Applies to |
|---|---|---|
| Working-set ceiling | half the PC's RAM, **never below 2 GiB** (a setting may raise or lower it) | every process of the conversion, children included |
| Private-memory (commit) ceiling | 8 GiB (a setting may raise it) | every process of the conversion, children included |
| Free RAM | a stop when less than 3 GiB is left free for about 3 s | the conversion as a whole, while a step runs |
| Disk | `PLINTH_MAX_NEW_BYTES` (the library's total over all runs) and the free-space reserve | the conversion as a whole (checked before it starts and while it runs) |

* The **2 GiB floor** (`WORKING_SET_FLOOR`) exists because a conversion program needs about that much for its interpreter, its
  libraries and its buffers; below it a program only pages itself to death. The ceiling is **half the installed RAM**
  (`WORKING_SET_CEILING_SHARE`). It used to be a flat 8 GiB, and the evidence in `docs/release-readiness.md` shows it *active for
  a whole conversion* (7.9 GiB against a 7.8997 GiB ceiling), i.e. the converter re-read from disk what it could have kept mapped.
  Half the RAM with the same floor and the free-RAM stop protects the PC just as well, and a 128 GB machine no longer throttles its
  converter.
* The **free-RAM stop** (`CONVERSION_FREE_RAM_FLOOR`, 3 GiB) is the rule the proofs used by hand, now in the product: free RAM is
  read at every look of the write-limit poll, and twelve looks in a row (about 3 s) below the floor end the step with
  `convert_free_ram_low`. A momentary dip is not a reason to throw away an hour of work; a real shortage is. A system that will not
  report free RAM says nothing and no stop is made on that figure.
* The working-set ceiling is a *hard* one (Windows trims the process when it is above it), so the clean pages of a mapped source
  file go back to the standby list early and do not drain free RAM. The private-memory ceiling is the job's own
  (`JOB_OBJECT_LIMIT_PROCESS_MEMORY`): a step that really needs more fails with `convert_memory_exceeded`.
* The numbers come from `MemoryLimits::with_settings(total RAM, EngineLimits::read())`: Plinth's defaults above, or the person's
  `conversion_working_set_mib` / `conversion_private_mib` in `settings.json` (0 = the default). A test can replace them as well.

## From the first instruction

A limit that is applied after a program has started is not a limit: a program that maps a big file in its first milliseconds is
already over it. So:

1. **Plinth's main process is never in the job.** It is the one that has to stay alive and answer the user.
2. **External programs** (Python converter steps, the Strata tokenizer) are created **suspended**, assigned to the job (which sets
   the working-set ceiling on the new process), and resumed only after that. The program's first instruction runs under the limit.
   The resume is `job::resume_process`: one `NtResumeProcess` call on the child's own process handle, which resumes the threads of
   that process and looks at nothing else on the machine. (It used to take a snapshot of every system thread and filter it by pid,
   which made the resume wait for the machine's thread count: 70-90 ms at 11 000 threads, 0.5 s at 41 000, 2.2 s at 101 000 on
   the same PC; before/after numbers and tests in `docs/evidence/resume-cost/`.)
3. **Plinth's own heavy steps** (Basalt requantize, MTP drafter) are not run in the main process. The main process starts itself
   again as a helper (`<plinth> __plinth-native-step`, the step described in the `PLINTH_NATIVE_STEP` environment variable) through
   the same launcher as the external programs, so the helper is in the job from its first instruction. The `plinth` CLI and the
   desktop app both call `native_step::maybe_run` at the top of `main` for this. (A host that does not call it fails the step with
   an error instead of running it unlimited.) Only the file clean-up steps, which read no model data, still run in the main process.
4. **The Strata tokenizer path** (`strata_tokenizer.py`, which also reads the model) goes through the same launcher
   (`convert::run_limited_output`): same job, same limits, same failure rule.
5. **Grandchildren keep the job** (a job is inherited). The ceiling for a *new member* does not depend on polling: the job reports
   every new member through an I/O completion port the moment it joins, and a watcher thread sets the ceiling on it then. A
   poll of the job's members (several times a second, while the step runs) is the backstop.
   The ceiling is **read back from the process, never remembered as done**: the watcher checks a new member every millisecond for
   its first 300 ms and every 10 ms up to 3 s, and the poll reads every member each time, and each sets the ceiling again where
   it is not in force. This is needed because the venv `python.exe` is a launcher that starts the real interpreter, and that
   interpreter's ceiling was seen going back to the inherited soft limit about 5 ms after it was set (found in the end-to-end
   conversion proof, `docs/evidence/conversion-limits/`); with a set-once rule it ran with no ceiling for the rest of the step.
   The ceiling came back within 7.8 ms of the reset the probe saw: the child's ceiling read flags 10 (the inherited soft limit) at
   9.3 ms and flags 6 (the hard ceiling) at 17.1 ms (`docs/evidence/conversion-limits/probe-after-fix.txt`). **That is the value
   observed once on this PC, not a bound.** How long a reset goes unnoticed depends on Windows scheduling, on when the
   completion-port message for the new member arrives and on the next poll, and none of the three has an 8 ms worst case; a reset
   could be seen later, and the watcher's next read, not a clock, is what ends the interval. What holds the whole time is the job's
   8 GiB private-memory (commit) limit: it is a property of the job, so a member has it from creation and keeps it across a reset of
   the working-set ceiling (that is a per-process setting, which is why the working-set ceiling, not this one, has to be re-applied).

## A start fails, it never waits for a click

Windows answers a program that is not a program (a text file named `.exe`, an old 16-bit image) with a **modal hard-error
dialog** from inside `CreateProcessW`, instead of returning an error — unless the process that calls it has
`SEM_FAILCRITICALERRORS` in its error mode. Nobody can click that box on a run without a visible window station (a service, a
scheduled task, a test runner started with `Start-Process`), and `CreateProcessW` does not return while the box is up. Rust also
serialises process starts behind one process-wide lock, so the stuck start then blocks every other start of the same process:
the whole `plinth-engines` test suite froze this way once (0 CPU, ten threads inside `Command::spawn`, no child process), on a
fixture whose "python" was a two-byte text file.

So every place that starts a program calls `plinth_runtime::dialogs::no_system_error_dialogs` first, and `plinth.exe` and the
desktop app call it at the top of `main` (their children inherit it). The bits are the two `cmd.exe` sets, and they are repaired
rather than assumed: a parent may hand down 0 (PowerShell 7's `Start-Process` does), and another library may have changed them.
A wrong interpreter or engine path in a build or in `settings.json` is then an ordinary failure — the conversion step fails,
the engine supervisor returns `StartFailed` — and never a wait for a click. `crates/plinth-engines/tests/no_error_dialog.rs`
starts such a file through a job and through the engine supervisor under a deadline: without the bits it fails in 20 s instead
of hanging.

## When a limit cannot be applied

Nothing runs unlimited. If the job cannot be created, the limits cannot be set on a process, or the ceiling of a new member
cannot be set:

* before the program ran: the program is killed without having run any code and the step fails;
* afterwards (a grandchild whose ceiling could not be set): the whole job is ended and the step fails.

The failure code is **`convert_memory_limit_unavailable`** (plain words: Plinth could not limit the memory of the conversion, so it
did not run or stopped it). The conversion stops there, the partial folder is kept like any failed step, and no pack is stamped.
A person can start it again; nothing is retried without limits.

## What this does not do

* The limits protect the PC's RAM. They do not make a conversion faster, and a conversion that needs more private memory than
  the private ceiling in one process fails (`convert_memory_exceeded`) rather than swapping. That ceiling is 8 GiB unless the
  person raises it in the settings screen, which is what a Strata step that needs more than 8 GiB needs.
* The disk budget is counted from the size of the work folder while the step runs (the main process looks at it), not from what
  the helper says it wrote.
* A conversion is still a long job: about 10 minutes for Basalt with the requantize step, an hour or more for the other routes.
  Plinth never starts one by itself, with one documented exception (below).

## The one automatic step

Plinth starts no conversion by itself: `run`, `serve`, `quickstart` and a restart after an engine update never convert. The single exception is **PolyStrata's tokenizer**: about 14 MB, a few seconds, made from the model's own GGUF
header by the PolyStrata tokenizer converter into the library. PolyStrata makes it again at the first start after an update
changes the control bundle. It goes through the same launcher and limits as any other step.

The tokenizer of a Strata **native pack** (`.strata`) is not part of that exception. It is a conversion like the others (job
`native-tokenizer`): the plan lists it as a conversion that needs approval (an upper bound of about three times the tokenizer files
plus 16 MiB), `plinth engine prepare m.strata --engine strata --max-write-bytes N` and the desktop's confirmation hold it to the
approved cap, the free-space reserve and `PLINTH_MAX_NEW_BYTES`, and a start or a restart after an update that finds it missing is
refused with the same sentence as any other conversion.

A restart that follows an engine update (`EngineHost::update_engine`) checks the plan of the start before it stops or prepares
anything: if the plan needs a conversion other than that tokenizer, the restart is refused with a sentence that says so, nothing is
prepared, and the person starts the model themselves (which shows what will be converted before it starts). When the update did not switch builds, the
model restarts with the launch options it had, including a build the person pinned; when it did switch, the model follows the
active build.
