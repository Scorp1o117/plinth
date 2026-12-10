// The download links of a prepare plan (issue #80, first stage): the Hugging Face address of each file the
// plan lists, model file first, companions (projector, PLE table, tokenizer) after it, one URL per line.
// Pure functions only: no DOM, no network, no probing, and nothing is invented — a plan that carries no
// repository or no revision yields no link, so the prepare page simply shows no copy button for it.
// tools/test-download-links.mjs imports this module as a data URL and checks the text.

const BASE = 'https://huggingface.co';

/** One path segment as the downloader's own URL builder encodes it (`%20`, `%2F` for a ref like `refs/pr/1`). */
const seg = (s) => encodeURIComponent(String(s).trim());

/** `path` with every segment encoded and the `/` separators kept (`sub dir/model #1.gguf`). */
const pathOf = (p) => String(p).trim().split('/').filter(Boolean).map(seg).join('/');

/**
 * The Hugging Face download address of `file` in `repo` at `revision`, or null when there is nothing real to
 * link to: a missing repo, revision or file, or a repository that only exists on this machine (an imported
 * folder, `local/...`). The shape is the one the downloader requests: `{repo}/resolve/{revision}/{file}`.
 */
export function resolveUrl(repo, revision, file) {
  const r = typeof repo === 'string' ? repo.trim() : '';
  const rev = typeof revision === 'string' ? revision.trim() : '';
  const f = typeof file === 'string' ? file.trim() : '';
  if (!r || !rev || !f || r.startsWith('local/')) return null;
  const repoPath = r.split('/').filter(Boolean).map(seg).join('/');
  if (!repoPath) return null;
  return `${BASE}/${repoPath}/resolve/${seg(rev)}/${pathOf(f)}`;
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

/** The URLs of a plan's files, model file first; a file with no real address is left out. */
export function downloadLinks(plan) {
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
