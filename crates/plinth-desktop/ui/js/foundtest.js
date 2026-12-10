// The start-up test a found engine build must pass, as the Studio shows it. The backend sends `found://state` as the test
// moves (the import, then each step it finishes); the command's answer is the result. This file is the pure part: given
// that state and a clock it says whether the test is still running and how long it has taken, and what it found.
// No DOM and no imports, so `tools/test-found-test.mjs` can run it on its own.

/** A found build's test state: null (nothing asked yet), `running`, or `done` with the command's result or the error. */
export function foundTestView(run, now = Date.now()) {
    const empty = { state: 'idle', busy: false, determinate: false, stage: null, steps: [], elapsed_s: 0, ok: false, smoke: null, error: null, result: null };
    if (!run || !run.root) return empty;
    const started = Number(run.started) || now;
    const ended = Number(run.ended) || now;
    const elapsed_s = Math.max(0, Math.floor(((run.state === 'running' ? now : ended) - started) / 1000));
    const steps = Array.isArray(run.steps) ? run.steps : [];
    if (run.state === 'running') {
        return { ...empty, state: 'running', busy: true, determinate: steps.length > 0, stage: run.stage || 'import', steps, elapsed_s };
    }
    const result = run.result || null;
    const smoke = result?.smoke || null;
    // Only the command's own `ok` says the build is active: a passed smoke test whose switch failed is still a failure.
    const ok = run.state === 'done' && result?.ok === true;
    return { ...empty, state: ok ? 'passed' : 'failed', determinate: Array.isArray(smoke?.steps) && smoke.steps.length > 0, steps, elapsed_s, ok, smoke, error: run.error || result?.error || null, result };
}
