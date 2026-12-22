// Pure NInfer command-line helpers shared by the Parameters preview. The device binding mirrors
// `ninfer::device_binding`: raw hardware-list indices become CUDA ordinals within the NVIDIA cards,
// and a build that documents neither `--device` nor `--devices` is bound with CUDA visibility.

export function ninferDeviceBinding(selected, gpus, caps) {
  const args = [], env = [];
  const cards = Array.isArray(selected)
    ? [...new Set(selected.map(Number).filter(Number.isFinite))].sort((a, b) => a - b)
    : [];
  if (!cards.length) return { args, env };
  const byIndex = new Map();
  for (const [i, g] of (gpus || []).entries()) {
    // Virtual display adapters are in the UI hardware list with engine_index: null; they are
    // not hardware-fact cards and must not shadow a real card's index.
    if (Object.prototype.hasOwnProperty.call(g || {}, 'engine_index') && !Number.isInteger(g.engine_index)) continue;
    byIndex.set(Number.isInteger(g?.engine_index) ? g.engine_index : i, g);
  }
  const nvidia = [...byIndex.entries()]
    .filter(([, g]) => String(g?.vendor || '').toLowerCase() === 'nvidia')
    .sort((a, b) => a[0] - b[0])
    .map(([n]) => n);
  // Like ninfer::device_binding, an explicitly selected list that names a missing or non-NVIDIA
  // card is reported as unknown instead of being collapsed onto the usable subset.
  const ordinals = cards.map((n) => {
    const g = byIndex.get(n);
    if (!g || String(g?.vendor || '').toLowerCase() !== 'nvidia') return -1;
    return nvidia.indexOf(n);
  });
  if (ordinals.some((i) => i < 0)) return { args, env };
  // No capability record is the same unprobed build the Rust adapter falls back to:
  // the baseline has neither device flag, so CUDA visibility carries the selection.
  const c = caps || { probed: false, flags: [] };
  const hasFlag = (flag) => c.probed === true && (Array.isArray(c.flags) ? c.flags : []).includes(flag);
  const order = ['CUDA_DEVICE_ORDER', 'PCI_BUS_ID'];
  if (ordinals.length === 1) {
    if (hasFlag('--device')) {
      args.push('--device', String(ordinals[0]));
      env.push(order);
    } else {
      env.push(order, ['CUDA_VISIBLE_DEVICES', String(ordinals[0])]);
    }
  } else if (hasFlag('--devices')) {
    args.push('--devices', ordinals.join(','));
    env.push(order);
  } else {
    env.push(order, ['CUDA_VISIBLE_DEVICES', ordinals.join(',')]);
  }
  return { args, env };
}

export function ninferRingEnv(caps, ringActive, window, retrieve) {
  const env = [];
  // An unprobed build (including a missing capability record) lets an explicit manual
  // ring request through instead of silently dropping it; a probed build without the
  // ring switches keeps them off.
  const c = caps || { probed: false, kvmem_ring: false, host_pageable: false, host_backed_reuse: false, ternary_fast: false };
  if (!c.kvmem_ring && (c.probed === true || !ringActive)) return env;
  if (c.host_pageable) env.push(['NINFER_HOST_PAGEABLE', '1']);
  if (c.host_backed_reuse) env.push(['NINFER_KV_REUSE_HOSTBACKED', '1']);
  if (c.ternary_fast) env.push(['NINFER_TERNARY_PTQ1_FAST', '1']);
  if (ringActive) {
    env.push(['NINFER_KV_WINDOW', String(window)]);
    if (retrieve != null) env.push(['NINFER_KV_RETRIEVE', String(retrieve)]);
    env.push(['NINFER_KV_RING', '1']);
  }
  return env;
}

/**
 * Query value for an explicit installed engine build. `BuildRef::dir_name` is `<version>-<backend>`;
 * the catalog route resolves it against the installed builds (and reports unknown if it is missing).
 */
export function buildQueryValue(build) {
  if (!build) return '';
  if (typeof build === 'string') return build;
  if (typeof build === 'object' && build.version != null && build.backend != null) {
    return `${build.version}-${build.backend}`;
  }
  return '';
}

/** The launch environment written ahead of the executable for the shell the person copies into. */
export function shellEnvPrefix(env, windows) {
  if (!env?.length) return '';
  const sorted = [...env].sort(([a], [b]) => a.localeCompare(b));
  // Windows copies target PowerShell: `$env:NAME = 'value'`. cmd.exe's `set "NAME=value" && ...`
  // is rejected by PowerShell, and the Parameters card names this shell beside the command.
  return windows
    ? sorted.map(([k, v]) => `$env:${k} = '${String(v).replace(/'/g, "''")}'; `).join('')
    : sorted.map(([k, v]) => `${k}=${v} `).join('');
}