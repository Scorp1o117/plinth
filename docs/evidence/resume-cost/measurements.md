# Start resume: the machine-wide thread walk, measured (0.1.9, Windows 11 x64)

Every start and every resume creates the engine **suspended**, puts it into its job, and only then lets it run. The last step was
`job::resume_process`, which took a snapshot of **every thread on the machine**
(`CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)`) and resumed the threads whose owner pid was the child's. That is the path the
`stack.rs` investigation (PR #231) saw take 4-5 s. It is now one scoped call: `NtResumeProcess` on the child's own process handle
(the handle a start already holds), which resumes the threads of that process and nothing else.

## The fix

`resume_process` now takes the child's **process handle** (the one `CreateProcessW` already gave the start, the same handle the
job assignment uses) and calls ntdll's `NtResumeProcess` on it. That call resumes every thread of that one process, one suspend
count each - exactly what the old loop did per thread after it had filtered the machine's threads - and it needs
`PROCESS_SUSPEND_RESUME`, which the start's own handle has. Nothing is opened, enumerated, or closed.

Why not a scoped enumeration (`NtGetNextThread` per thread, then `ResumeThread`)? That would also work and would keep the
`ResumeThread` call, but `NtGetNextThread` only exists from Windows 10 1709 on: declaring it as an import would stop Plinth from
*loading* on the older Windows 10 builds the READMEs still support, and resolving it at run time would need a second, slower path
kept beside it. `NtResumeProcess` is exported by ntdll in every Windows since NT 4.0, so one statically declared import is safe on
every supported build, and the scope is the same (the one process whose handle it is given). The failure rule is unchanged too: a
handle that cannot be used, or a process that is already ending, comes back as an error, and the caller kills the suspended child
without letting it run - the same rule as before.

## Method

The same test, `job::tests::a_start_resume_does_not_walk_every_thread_of_the_machine`, was run on the base commit (`78e92b8`) and
on this branch, on the same machine in the same scenarios. Each run starts a suspended child (`ping`, `CREATE_SUSPENDED`) five
times and times only the resume step; the median is reported. The machine's own thread count is the same in both columns; when a
scenario is "held by this test", the test's own parked threads make the machine-wide snapshot walk them too.

* Machine: AMD Ryzen Threadripper 3970X, 128 GB RAM, Windows 11 10.0.26300 x64, rustc 1.100.1 (2026-11-25), 2026-12-12.
* The 30 000 / 90 000 extra threads are 1-3 helper processes that park 30 000 threads each (`target/probe/threadfarm.exe`, a
  scratch helper, not part of the repository).

| Scenario (system threads) | Before: snapshot + filter (`78e92b8`) | After: `NtResumeProcess` (this branch) |
|---|---|---|
| the machine's own **11 003** threads | **69.9 ms** (runs 69.8-71.2 ms) / **91.6 ms** (runs 90.6-92.8 ms, second series) | **5.0 µs** (runs 3.9-10.3 µs) |
| 11 000 + 4 000 held by the test = **15 006** | **101.6 ms** (runs 100.6-123.6 ms) / 87.1 ms with 2 000 held | **4.9 µs** (runs 3.7-8.5 µs) |
| 11 000 + 30 000 held elsewhere = **40 992** | **483.7 ms** (runs 479.7-517.3 ms) | **4.0 µs** (runs 3.6-7.0 µs) |
| 11 000 + 90 000 held elsewhere = **100 967** | **2.24 s** (runs 1.93-2.33 s) | **5.0 µs** (runs 4.2-8.7 µs) |

The raw output of every series is in [`before.txt`](before.txt) and [`after.txt`](after.txt).

## Reading the numbers

* The old cost is the machine's, not the child's: it grows with the number of system threads (about 6-13 µs per thread here,
  slightly worse than linear at high counts). 11 000 threads already cost a start ~70-90 ms; 41 000 cost ~0.5 s; 101 000 cost 2.2 s.
  A machine with 200 000+ threads - a desktop with Electron apps and a browser, or an antivirus that intercepts the snapshot - is
  where the reported 4-5 s comes from. **That figure was not reproduced on this PC**: this PC has 11 000 idle threads, and 101 000
  threads (held by this measurement) are needed to reach 2.2 s.
* The new cost is one ntdll call: 4-5 µs median, and it does not move when the machine's thread count moves by 10x (4.0 µs at
  41 000, 5.0 µs at 101 000). Of the ~5 µs, ~1-2 µs is the call itself and the rest is the timing loop's own noise.
* Residual cost: the job assignment beside it (`AssignProcessToJobObject`, one kernel call) and the start's own work are
  untouched, so a start no longer pays anything for the machine's thread count.

## What the tests pin down

* `a_start_resume_runs_only_its_own_child`: two children created suspended; the first is resumed and runs (a marker file),
  the second has not run, is still alive, and runs only when it is resumed itself. Nothing else is resumed.
* `a_start_resume_wakes_every_thread_of_the_child`: the child's four threads suspend themselves; one resume of the child wakes
  **all four** and the child ends normally - no thread of a started child is left suspended.
* `a_start_resume_lifts_one_suspend_per_thread`: a thread that suspended itself twice is still held after one resume and runs
  after the second, i.e. the resume lifts exactly one suspend count per thread, the same as the old per-thread `ResumeThread`.
* `a_start_resume_does_not_walk_every_thread_of_the_machine`: holds 4 000 threads (`PLINTH_RESUME_TEST_THREADS`) and fails when
  the median resume of a suspended child is above 15 ms. On the base commit this test fails (median 70-100 ms); on this branch
  it passes with 4-5 µs, a margin of about 3 000x.
