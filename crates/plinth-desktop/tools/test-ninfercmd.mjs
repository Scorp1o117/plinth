// NInfer command preview helpers: mixed-vendor CUDA ordinals, capability-aware device binding,
// KV-ring environment variables, and the shell prefix the copy action puts in front of argv.
// Run: node --test tools/test-ninfercmd.mjs
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { buildQueryValue, ninferDeviceBinding, ninferRingEnv, shellEnvPrefix } from '../ui/js/ninfercmd.js';

const GPUS = [
  { name: 'Intel Arc', vendor: 'intel', engine_index: 0 },
  { name: 'NVIDIA helper', vendor: 'nvidia', engine_index: 1 },
  { name: 'NVIDIA render', vendor: 'nvidia', engine_index: 2 },
];
const CAPS = { probed: true, flags: ['--device', '--devices'], kvmem_ring: true, host_pageable: true, host_backed_reuse: true, ternary_fast: true };

test('explicit cards become CUDA ordinals within the NVIDIA cards', () => {
  assert.deepEqual(ninferDeviceBinding([1], GPUS, CAPS), {
    args: ['--device', '0'],
    env: [['CUDA_DEVICE_ORDER', 'PCI_BUS_ID']],
  });
  assert.deepEqual(ninferDeviceBinding([1, 2], GPUS, CAPS), {
    args: ['--devices', '0,1'],
    env: [['CUDA_DEVICE_ORDER', 'PCI_BUS_ID']],
  });
});

test('an unprobed or missing capability record binds through CUDA visibility like the Rust adapter', () => {
  assert.deepEqual(ninferDeviceBinding([1], GPUS, null), {
    args: [],
    env: [['CUDA_DEVICE_ORDER', 'PCI_BUS_ID'], ['CUDA_VISIBLE_DEVICES', '0']],
  });
  assert.deepEqual(ninferDeviceBinding([1, 2], GPUS, null), {
    args: [],
    env: [['CUDA_DEVICE_ORDER', 'PCI_BUS_ID'], ['CUDA_VISIBLE_DEVICES', '0,1']],
  });
  assert.deepEqual(ninferDeviceBinding([1, 2], GPUS, { probed: false, flags: [] }), {
    args: [],
    env: [['CUDA_DEVICE_ORDER', 'PCI_BUS_ID'], ['CUDA_VISIBLE_DEVICES', '0,1']],
  });
});

test('a build without device flags is bound through CUDA visibility', () => {
  const caps = { probed: true, flags: [] };
  assert.deepEqual(ninferDeviceBinding([1], GPUS, caps), {
    args: [],
    env: [['CUDA_DEVICE_ORDER', 'PCI_BUS_ID'], ['CUDA_VISIBLE_DEVICES', '0']],
  });
  assert.deepEqual(ninferDeviceBinding([1, 2], GPUS, caps), {
    args: [],
    env: [['CUDA_DEVICE_ORDER', 'PCI_BUS_ID'], ['CUDA_VISIBLE_DEVICES', '0,1']],
  });
});

test('automatic loading keeps no explicit device binding and a non-NVIDIA card is not launched', () => {
  assert.deepEqual(ninferDeviceBinding([], GPUS, CAPS), { args: [], env: [] });
  assert.deepEqual(ninferDeviceBinding([0], GPUS, CAPS), { args: [], env: [] });
  // An explicitly selected list mixing an Intel card and an NVIDIA card is not collapsed onto the NVIDIA subset.
  assert.deepEqual(ninferDeviceBinding([0, 1], GPUS, CAPS), { args: [], env: [] });
  // A card index that is not in the hardware facts is also not dropped to bind the rest.
  assert.deepEqual(ninferDeviceBinding([1, 9], GPUS, CAPS), { args: [], env: [] });
});

test('ordered UI hardware lists keep engine_index and ignore virtual display adapters', () => {
  const ordered = [
    { name: 'Intel Arc', vendor: 'intel', engine_index: 0 },
    { name: 'Virtual display', vendor: 'other', engine_index: null },
    { name: 'NVIDIA render', vendor: 'nvidia', engine_index: 2 },
    { name: 'NVIDIA helper', vendor: 'nvidia', engine_index: 1 },
  ];
  assert.deepEqual(ninferDeviceBinding([2], ordered, CAPS), {
    args: ['--device', '1'],
    env: [['CUDA_DEVICE_ORDER', 'PCI_BUS_ID']],
  });
  assert.deepEqual(ninferDeviceBinding([1, 2], ordered, CAPS), {
    args: ['--devices', '0,1'],
    env: [['CUDA_DEVICE_ORDER', 'PCI_BUS_ID']],
  });
  assert.deepEqual(ninferDeviceBinding([2, 0], ordered, CAPS), { args: [], env: [] });
});

test('KV ring environment matches the effective launch settings', () => {
  assert.deepEqual(ninferRingEnv(CAPS, true, 8192, 512), [
    ['NINFER_HOST_PAGEABLE', '1'],
    ['NINFER_KV_REUSE_HOSTBACKED', '1'],
    ['NINFER_TERNARY_PTQ1_FAST', '1'],
    ['NINFER_KV_WINDOW', '8192'],
    ['NINFER_KV_RETRIEVE', '512'],
    ['NINFER_KV_RING', '1'],
  ]);
  assert.deepEqual(ninferRingEnv(CAPS, false, 8192, null), [
    ['NINFER_HOST_PAGEABLE', '1'],
    ['NINFER_KV_REUSE_HOSTBACKED', '1'],
    ['NINFER_TERNARY_PTQ1_FAST', '1'],
  ]);
  assert.deepEqual(ninferRingEnv({ ...CAPS, kvmem_ring: false }, true, 8192, 512), []);
  // An unprobed build may have the ring even though the cache has not learned it; explicit manual ring settings pass.
  assert.deepEqual(ninferRingEnv({ probed: false, kvmem_ring: false, host_pageable: false, host_backed_reuse: false, ternary_fast: false }, true, 8192, 512), [
    ['NINFER_KV_WINDOW', '8192'],
    ['NINFER_KV_RETRIEVE', '512'],
    ['NINFER_KV_RING', '1'],
  ]);
  assert.deepEqual(ninferRingEnv({ probed: false, kvmem_ring: false }, false, 8192, null), []);
  assert.deepEqual(ninferRingEnv(null, true, 8192, 512), [
    ['NINFER_KV_WINDOW', '8192'],
    ['NINFER_KV_RETRIEVE', '512'],
    ['NINFER_KV_RING', '1'],
  ]);
  assert.deepEqual(ninferRingEnv(null, false, 8192, null), []);
});

test('the copied command carries environment assignments in the advertised shell', () => {
  const env = [['CUDA_DEVICE_ORDER', 'PCI_BUS_ID'], ['NINFER_KV_RING', '1']];
  assert.equal(shellEnvPrefix(env, true), "$env:CUDA_DEVICE_ORDER = 'PCI_BUS_ID'; $env:NINFER_KV_RING = '1'; ");
  assert.equal(shellEnvPrefix(env, false), 'CUDA_DEVICE_ORDER=PCI_BUS_ID NINFER_KV_RING=1 ');
  assert.equal(shellEnvPrefix([], true), '');

  // Windows copies use PowerShell syntax and keep both the selected device visibility and KV ring.
  const caps = { probed: true, flags: [], kvmem_ring: true };
  const binding = ninferDeviceBinding([1, 2], GPUS, caps);
  const combined = [...binding.env, ...ninferRingEnv(caps, true, 8192, null)];
  assert.equal(
    shellEnvPrefix(combined, true),
    "$env:CUDA_DEVICE_ORDER = 'PCI_BUS_ID'; $env:CUDA_VISIBLE_DEVICES = '0,1'; $env:NINFER_KV_RING = '1'; $env:NINFER_KV_WINDOW = '8192'; ",
  );
});

test('an explicit build reference becomes the catalog query value', () => {
  assert.equal(buildQueryValue({ version: '120a', backend: 'cuda13' }), '120a-cuda13');
  assert.equal(buildQueryValue('120a-cuda13'), '120a-cuda13');
  assert.equal(buildQueryValue(null), '');
});