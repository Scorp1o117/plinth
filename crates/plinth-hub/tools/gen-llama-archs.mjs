#!/usr/bin/env node
// Generate crates/plinth-hub/data/llama-archs.json from one source file of a pinned llama.cpp tag:
//   src/llama-arch.cpp   (the LLM_ARCH_NAMES table and the llm_arch_is_* predicates)
//
// Usage:  node crates/plinth-hub/tools/gen-llama-archs.mjs [tag]   (default: the tag in the existing data file, else b12971)
//         node crates/plinth-hub/tools/gen-llama-archs.mjs b12971 --file path/to/llama-arch.cpp   (offline, same parser)
//
// Only that one file is fetched. The output records the tag, the URL and the SHA-256 of the fetched
// source, so a reviewer can re-run the script and diff the result. Nothing here is hand-edited.

import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync, existsSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const out = join(here, '..', 'data', 'llama-archs.json');

const args = process.argv.slice(2);
const fileIdx = args.indexOf('--file');
const localFile = fileIdx >= 0 ? args[fileIdx + 1] : null;
const positional = args.filter((a, i) => !a.startsWith('--') && i !== fileIdx + 1);
let tag = positional[0];
if (!tag) {
  tag = existsSync(out) ? JSON.parse(readFileSync(out, 'utf8')).llama_cpp_tag : 'b12971';
}

const url = `https://raw.githubusercontent.com/ggml-org/llama.cpp/${tag}/src/llama-arch.cpp`;
let src;
if (localFile) {
  src = readFileSync(localFile, 'utf8');
} else {
  const res = await fetch(url);
  if (!res.ok) throw new Error(`GET ${url}: HTTP ${res.status}`);
  src = await res.text();
}
const sha256 = createHash('sha256').update(src).digest('hex');

// 1. LLM_ARCH_NAMES = { { LLM_ARCH_X, "name" }, ... };
const start = src.indexOf('LLM_ARCH_NAMES = {');
if (start < 0) throw new Error('LLM_ARCH_NAMES table not found; llama-arch.cpp layout changed');
const end = src.indexOf('};', start);
const table = src.slice(start, end);
const byEnum = new Map();
const archs = [];
for (const m of table.matchAll(/\{\s*(LLM_ARCH_[A-Z0-9_]+)\s*,\s*"([^"]+)"\s*\}/g)) {
  byEnum.set(m[1], m[2]);
  archs.push({ name: m[2], enum: m[1] });
}
if (archs.length < 50) throw new Error(`only ${archs.length} architectures parsed; parser is wrong`);

// 2. predicate functions: collect `case LLM_ARCH_X:` labels that lead to `return true;`
function predicate(fn) {
  const i = src.indexOf(`bool ${fn}(`);
  if (i < 0) return null;
  const body = src.slice(i, src.indexOf('\n}\n', i));
  const t = body.indexOf('return true;');
  const cases = [...body.slice(0, t).matchAll(/case\s+(LLM_ARCH_[A-Z0-9_]+)\s*:/g)].map((m) => m[1]);
  // functions of the form `switch { case ...: return false; default: return true; }` are inverted
  if (/default:\s*return true;/.test(body) && !/default:\s*return false;/.test(body)) return { inverted: true, cases };
  return { inverted: false, cases };
}
function names(p) {
  if (!p || p.inverted) return [];
  return p.cases.map((e) => byEnum.get(e)).filter(Boolean).sort();
}

const doc = {
  llama_cpp_tag: tag,
  source_url: url,
  source_sha256: sha256,
  generated_by: 'crates/plinth-hub/tools/gen-llama-archs.mjs',
  note: 'Architecture names are the values of general.architecture that this llama.cpp build can load. Do not edit by hand; re-run the script.',
  archs: archs.map((a) => a.name).sort(),
  traits: {
    recurrent: names(predicate('llm_arch_is_recurrent')),
    hybrid: names(predicate('llm_arch_is_hybrid')),
    diffusion: names(predicate('llm_arch_is_diffusion')),
  },
};
writeFileSync(out, JSON.stringify(doc, null, 2) + '\n');
console.log(`wrote ${out}: tag ${tag}, ${doc.archs.length} architectures, ` +
  `${doc.traits.recurrent.length} recurrent, ${doc.traits.hybrid.length} hybrid, ${doc.traits.diffusion.length} diffusion, source sha256 ${sha256}`);
