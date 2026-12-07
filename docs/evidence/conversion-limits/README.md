# Conversion limits, end to end: the MTP pack made again with the helper process and the job limits

What this shows: the Basalt v0.7.1 MTP pack of the SC117 Qwen4 GGUF, converted again with a release `plinth.exe`, with the helper
process (`__plinth-native-step`) doing the requantize and MTP steps, and with every process of the conversion in the job with its
working-set ceiling. The contract is in [../../conversion-memory.md](../../conversion-memory.md).

**The proof found a hole in the first version of the limits, and it is fixed.** Two conversions were stopped by the monitor at
available RAM under 3 GB before the fix (folder `run-aborted-before-fix/`, see below). The third, with the fix, finished.

PC: RTX 5070 Ti 16 GB, 31.6 GiB RAM. Ceiling of a process' working set: RAM / 4 = **8,482,279,424 bytes (7.8997 GiB)**; private memory 8 GiB.
Paths in the files are scrubbed (`<work>` is the workspace folder).

## The hole

The converter is started through the venv `python.exe`, which is a launcher: it starts the real interpreter as a child. The
watcher put the ceiling on that child when it joined the job (flag value 6, hard maximum), and about 5 ms later the child's ceiling
went back to the soft limit it inherits (flag value 10). The first version remembered "this process has its ceiling" and never looked
again, so the real interpreter ran with none: in the second aborted run its working set reached 12.1 GB (`run-aborted-before-fix/mon.csv`,
the python rows show `ws_flags` 10 and `ws_gb` going past 8) and available RAM fell to 2.97 GB (`abort.txt`, at 57.5 s).
The unit tests did not catch it because their grandchild is a copy of the test program, which is not a launcher.

Fix (commit `4fb195f`, `crates/plinth-engines/src/job.rs`): the ceiling is read back from the process (`GetProcessWorkingSetSizeEx`) and
set again where it is not in force, never remembered. The watcher checks a new member every millisecond for 300 ms and every
10 ms up to 3 s, and the poll reads every member each time. `probe-after-fix.txt`: the child still loses its ceiling at +9 ms and has it
again at +17 ms. A new test (`a_launcher_started_interpreter_keeps_its_ceiling`, runs when `PLINTH_TEST_VENV_PYTHON` names a venv python)
checks that every member has its ceiling at every look from 400 ms on.

## The run with the fix (`run-ok/`)

Command: `plinth engine prepare --engine basalt --experimental --build v0.7.1 <gguf>` (release build, `PLINTH_MAX_NEW_BYTES` raised for
this run only). `mon.csv` has a sample every 2 s (available RAM, free-list, commit, modified, standby, and per process: working set,
private bytes, peak working set, peak pagefile, working-set limit and flags). `procs.csv` has one row for each process the first time
it was seen. `tools/` has the monitor.

**Time per step** (from `prepare.log`; total **208.3 s**, release build; the debug build of RC5.5 took 306.6 s):

| step | what | time |
|---|---|---|
| 1 | requantize 24 Q6_K down tensors to Q8_0 (helper process) | 14.8 s |
| 2 | write the MTP drafter layer (helper process) | 2.6 s |
| 3 | convert (convert.py, 4 workers) | 96.8 s |
| 4 | verify every tensor against the GGUF | 77.7 s (`verify: OK in 76 s`) |
| 5 | check the four split tensors | 16.4 s |
| 6, 7 | delete the two temporary folders | under 0.1 s |

**Steps 1 and 2 ran in the helper process.** `procs.csv`: pid 16436 (step 1) and pid 24056 (step 2), both with parent 10304 (the
`plinth engine prepare` process) and the command line `plinth.exe __plinth-native-step`. Working set at most 0.085 GiB, private at most 0.107 GiB.

**Every process was in the job with its ceiling from its start.** 17 processes other than the main one were seen (2 helpers, the
venv launchers, the real interpreters, 4 multiprocessing workers, 5 `conhost.exe`). In all 298 samples of them `ws_flags` is 6
(hard ceiling) and `ws_max` is 8,482,279,424. The first sample of each had a working set of at most 0.053 GiB and flags 6.
(`in_job` is 1 for the main process too, because the terminal that ran the test is itself in a job, so the flags are the proof, not that column.)

**The working set held at the ceiling.** Highest python working set in any sample: **7.900 GiB** (ceiling 7.8997 GiB; the CSV has a
resolution of 0.001 GiB), the process' peak working set counter says 7.900 as well; no sample above. The sum of the five python
processes of step 3 was at most 7.904 GiB. Highest private bytes: 1.507 GiB (limit 8 GiB); highest peak pagefile 1.578 GiB.
Lowest available RAM of the run: **7.44 GB** (at 48 s, in step 3), against 2.97 GB and an abort at the same point before the fix.
Highest commit 26.62 GB; modified pages at most 1.73 GB.

**Pack verify and split check passed.** Step 4 ends with `verify: OK in 76 s`. Step 5 (`verify_split.py`) has no line of its own
that says "passed"; it passed because steps 6 and 7 (`the pack passed its checks`) started after it, and the command exited 0
with `Prepared in 208.3s`.

**The pack** (`pack.txt`): 38,717,441,500 bytes, SHA-256 `62B1C226D3C9762B08D3EC01004DB8DFE9807EACE4C9E982FDAF7BFCBE244193`; the
folder with its stamp and two reports is 38,717,460,716 bytes. **It is byte for byte the same as the old MTP pack** (same size, same
SHA-256), as expected when only the identity changed. The stamp differs in the fingerprint, the three tool digests and the creation time.

## Plan check (`plan-check.txt`)

The default start picks Basalt v0.7.1 and the new pack `pack-8788c37729faeec3` ("stamp checked", nothing to convert, so it is fresh).
`--build v0.6.2` still picks `pack-cec7060d4cd7baea`.

## One run on v0.7.1 (`run-v071/`)

`plinth run ... --engine basalt --experimental --build v0.7.1 --context 4096`: ready in 12.9 s; one chat (`chat.json`, HTTP 200,
0.68 s, "Hello! I hope you're having a good day."); `engine.log` has `mtp: draft layer loaded, 297 MiB of VRAM` and
`draft head over 106056 tokens`, and later requests show drafts accepted ("accepted 5 of 11", "accepted 4 of 4"). Ctrl+C stopped it in
2.4 s with no plinth or basalt process left, and VRAM went back to 2123 MiB (`mon.csv`). Lowest available RAM during the load: 7.76 GB.

## After that

The old not-fresh MTP pack folder `pack-bfc4e2aafc5bb00d` (38,717,460,716 bytes) was removed once the new pack had passed the steps above.
`derived/basalt` now holds `pack-8788c37729faeec3` (38,717,460,716 bytes) and `pack-cec7060d4cd7baea` (36,880,335,968 bytes).

## Limits of this evidence

One PC and one model. The sampler takes about 0.1 s for each look at the process tree, so a state shorter than that can be missed (the
8 ms between the reset and the new ceiling is in `probe-after-fix.txt`, not in `mon.csv`). The first run (monitor missed the real interpreter,
stopped at under 3 GB) is not kept.
