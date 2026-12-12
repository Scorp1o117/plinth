// The download links of a prepare plan (issue #80): the address of each file the plan lists on the
// source the person chose (Hugging Face by default, ModelScope when the source order says so), model
// file first, companions (projector, PLE table, tokenizer) after it, one URL per line. Pure functions
// only: no DOM, no network, no probing, and nothing is invented — a plan that carries no repository
// or no revision yields no link, so the prepare page simply shows no copy button for it. A native
// pack plan carries no ModelScope source (native packs stay Hugging Face downloads), so it only ever
// yields Hugging Face links.
// tools/test-download-links.mjs imports this module as a data URL and checks the text.

const BASE = 'https://huggingface.co';
const MS_BASE = 'https://modelscope.cn';

/** One path segment as the downloader's own URL builder encodes it (`%20`, `%2F` for a ref like `refs/pr/1`). */
const seg = (s) => encodeURIComponent(String(s).trim());

/** `path` with every segment encoded and the `/` separators kept (`sub dir/model #1.gguf`). */
const pathOf = (p) => String(p).trim().split('/').filter(Boolean).map(seg).join('/');

/**
 * The Hugging Face download address of `file` in `repo` at `revision`, or null when there is nothing real to
 * link to: a missing repo, revision or file, or a repository that only exists on this machine (an imported
 * folder, `local/...`). The shape is the one the downloader requests: `{repo}/resolve/{revision}/{file}`.
 */
export function resolveUrl(repo, revision, file, base = BASE) {
  const r = typeof repo === 'string' ? repo.trim() : '';
  const rev = typeof revision === 'string' ? revision.trim() : '';
  const f = typeof file === 'string' ? file.trim() : '';
  if (!r || !rev || !f || r.startsWith('local/')) return null;
  const repoPath = r.split('/').filter(Boolean).map(seg).join('/');
  if (!repoPath) return null;
  return `${String(base || BASE).replace(/\/+$/, '')}/${repoPath}/resolve/${seg(rev)}/${pathOf(f)}`;
}

/**
 * The ModelScope download address of `file` — `https://modelscope.cn/models/{repo}/resolve/{revision}/{file}`
 * (issue #80, second stage; the same shape the downloader requests). The revision stays as written:
 * ModelScope answers `main` on this address even though its files listing wants `master`.
 */
export function modelscopeResolveUrl(repo, revision, file, base = MS_BASE) {
  const r = typeof repo === 'string' ? repo.trim() : '';
  const rev = typeof revision === 'string' ? revision.trim() : '';
  const f = typeof file === 'string' ? file.trim() : '';
  if (!r || !rev || !f || r.startsWith('local/')) return null;
  const repoPath = r.split('/').filter(Boolean).map(seg).join('/');
  if (!repoPath) return null;
  return `${String(base || MS_BASE).replace(/\/+$/, '')}/models/${repoPath}/resolve/${seg(rev)}/${pathOf(f)}`;
}

/** The registry a plan chose for one file: its own `downloads[i].source` when the plan carries one
 *  (a fallback is per file), else the plan's overall source. */
export function planFileSource(plan, name) {
  const d = (Array.isArray(plan?.downloads) ? plan.downloads : []).find((x) => x && x.name === name);
  if (d && (d.source === 'modelscope' || d.source === 'huggingface')) return d.source;
  return planSource(plan);
}

/** The base a plan chose for one file: the endpoint that served its listing, else the registry default. */
function planFileBase(plan, name, kind) {
  const d = (Array.isArray(plan?.downloads) ? plan.downloads : []).find((x) => x && x.name === name);
  return d && typeof d.source_endpoint === 'string' && d.source_endpoint.trim() ? d.source_endpoint.trim() : (kind === 'modelscope' ? MS_BASE : BASE);
}

/**
 * The source a plan's copy-links use: ModelScope only when the plan's source order puts it first (or
 * alone) *and* the plan offers a ModelScope base. A native pack plan (empty `source_plan`) or a
 * Hugging Face order yields Hugging Face links — the copy uses the chosen source, never a guess.
 */
export function planSource(plan) {
  if (plan?.source_locked && plan.source_authority) return plan.source_authority;
  const order = typeof plan?.source_order === 'string' ? plan.source_order.trim() : '';
  const first = Array.isArray(plan?.source_plan) ? plan.source_plan.find((s) => s && typeof s.endpoint === 'string' && s.endpoint.trim()) : null;
  const msFirst = first?.kind === 'modelscope' || order === 'modelscope_first' || order === 'modelscope_only';
  if (!msFirst) return 'huggingface';
  // A plan that offers no ModelScope base never yields a ModelScope link.
  const offers = Array.isArray(plan?.source_plan) && plan.source_plan.some((s) => s?.kind === 'modelscope');
  return offers ? 'modelscope' : 'huggingface';
}

/** The first source entry of a plan (for the "current source" line): `{kind, endpoint}` or null. */
export function planFirstSource(plan) {
  if (plan?.source_locked && plan.source_authority && plan.source_authority_endpoint) {
    return { kind: plan.source_authority, endpoint: plan.source_authority_endpoint };
  }
  const list = Array.isArray(plan?.source_plan) ? plan.source_plan : [];
  const first = list.find((s) => s && typeof s.endpoint === 'string' && s.endpoint.trim());
  return first ? { kind: first.kind === 'modelscope' ? 'modelscope' : 'huggingface', endpoint: first.endpoint.trim() } : null;
}

/** The shard a split model's file is part of (`big-00001-of-00002.gguf` → base + part), or null. */
function shardOf(name) {
  const m = /^(.*)-(\d+)-of-(\d+)(\.gguf)$/i.exec(String(name).trim());
  return m ? { base: m[1], part: Number(m[2]) } : null;
}

/**
 * The files of a plan in the order the links are copied: the model file's own group first (a split model's
 * shards in part order, whatever order the plan listed them in), then the companions in the plan's order
 * (projector, PLE table, tokenizer files). Paths are listed once.
 */
export function planFiles(plan) {
  const listed = (Array.isArray(plan?.downloads) ? plan.downloads : [])
    .map((d) => (typeof d === 'string' ? d : d?.name))
    .filter((n) => typeof n === 'string' && n.trim())
    .map((n) => n.trim());
  const files = [...new Set(listed)];
  const main = typeof plan?.file === 'string' ? plan.file.trim() : '';
  const mainShard = shardOf(main);
  if (mainShard) {
    const group = files.map((n) => [shardOf(n), n]).filter(([s]) => s && s.base === mainShard.base);
    if (group.length) {
      const inGroup = new Set(group.map(([, n]) => n));
      return [...group.sort((a, b) => a[0].part - b[0].part).map(([, n]) => n), ...files.filter((n) => !inGroup.has(n))];
    }
  }
  if (main && files.includes(main)) return [main, ...files.filter((n) => n !== main)];
  return files;
}

/**
 * The URLs of a plan's files, model file first, on the source the plan chose; a file with no real
 * address is left out.
 */
export function downloadLinks(plan) {
  const urls = planFiles(plan).map((f) => {
    const kind = planFileSource(plan, f);
    const base = planFileBase(plan, f, kind);
    const revision = plan?.revision || (kind === plan?.source_authority ? plan?.smart_source_commit : null);
    return kind === 'modelscope' ? modelscopeResolveUrl(plan?.repo, revision, f, base) : resolveUrl(plan?.repo, revision, f, base);
  }).filter(Boolean);
  return [...new Set(urls)];
}

/**
 * The URLs of a plan's files on Hugging Face, model file first — what a ModelScope-first plan still
 * falls back to, so the prepare page can offer them honestly beside the ModelScope links.
 */
export function huggingFaceLinks(plan) {
  const urls = planFiles(plan).map((f) => resolveUrl(plan?.repo, plan?.revision, f)).filter(Boolean);
  return [...new Set(urls)];
}

/** The URLs as the clipboard text: one per line, no blanks, no repeats, '' when there is nothing to copy. */
export function linksText(links) {
  const seen = new Set();
  const lines = [];
  for (const link of Array.isArray(links) ? links : []) {
    if (typeof link !== 'string') continue;
    const url = link.trim();
    if (!url || seen.has(url)) continue;
    seen.add(url);
    lines.push(url);
  }
  return lines.join('\n');
}
