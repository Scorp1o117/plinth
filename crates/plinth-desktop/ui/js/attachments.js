// Attachments in the chat composer (issue #239): what a file is, whether it may be attached, and the markup the chip
// and the finished message show. No imports and no DOM, so tools/test-chat-attachments.mjs can load this file as a data
// URL and pin the rules without a window.
//
// The page reads the file locally — a picker, a drop or a paste hands it the bytes — and sends the text or a `data:`
// URL with the message. Nothing is uploaded: the only reader is the local engine, through the gateway on this PC.
//
// These limits mirror `plinth_engines::attachments` (the backend checks them again, because the bytes of a message
// reach the request builder from here). PDF and Office files are not read in this stage: a scan is refused with the
// sentence that says so, never sent as bytes the model cannot read.

/** The four limits the composer applies before it reads a byte. */
export const ATTACH = {
  /** A picture's bytes on disk. */
  image_bytes: 10_000_000,
  /** A text file's bytes on disk. */
  text_bytes: 4_000_000,
  /** How much of a text file is sent; the rest is left out and the model is told so. */
  include_bytes: 256_000,
  /** Files on one message. */
  count: 8,
};

export const IMAGE_EXT = ['png', 'jpg', 'jpeg', 'webp', 'gif', 'bmp'];

/** The same extensions `plinth_engines::attachments::TEXT_EXTENSIONS` reads: prose, markup, config and code. */
export const TEXT_EXT = [
  'txt', 'text', 'md', 'markdown', 'mdx', 'rst', 'adoc', 'csv', 'tsv', 'log', 'json', 'jsonl', 'ndjson',
  'yaml', 'yml', 'toml', 'ini', 'cfg', 'conf', 'env', 'properties', 'xml', 'html', 'htm', 'css', 'scss',
  'sass', 'less', 'svg', 'sql', 'graphql', 'gql', 'proto', 'diff', 'patch',
  'js', 'mjs', 'cjs', 'ts', 'tsx', 'jsx', 'vue', 'svelte', 'py', 'pyi', 'rs', 'go', 'java', 'kt', 'kts',
  'c', 'h', 'cc', 'cpp', 'cxx', 'hpp', 'hh', 'cs', 'rb', 'php', 'swift', 'm', 'mm', 'dart', 'lua', 'pl',
  'r', 'jl', 'scala', 'clj', 'ex', 'exs', 'erl', 'hs', 'ml', 'nim', 'zig', 'sh', 'bash', 'zsh', 'fish',
  'ps1', 'psm1', 'bat', 'cmd', 'cmake', 'gradle', 'make', 'mk', 'dockerfile', 'tf', 'hcl', 'tex', 'bib',
];

/** Extensions never read as text, whatever MIME type the picker reports (mirrors `BINARY_EXTENSIONS` in the backend). */
export const BINARY_EXT = ['pdf', 'doc', 'docx', 'xls', 'xlsx', 'ppt', 'pptx', 'odt', 'ods', 'odp', 'rtf', 'epub', 'pages', 'numbers', 'key', 'mp3', 'wav', 'flac', 'ogg', 'm4a', 'aac', 'mp4', 'm4v', 'mov', 'mkv', 'avi', 'webm', 'wmv', 'zip', 'rar', '7z', 'gz', 'tgz', 'bz2', 'xz', 'tar', 'exe', 'msi', 'dll', 'so', 'dylib', 'iso', 'img', 'bin', 'db', 'sqlite', 'parquet', 'arrow', 'safetensors', 'gguf', 'onnx', 'pt', 'pth', 'ckpt', 'pkl', 'npy', 'npz', 'woff', 'woff2', 'ttf', 'otf', 'ico', 'icns', 'psd', 'ai', 'sketch', 'fig', 'blend', 'stl', 'obj', 'fbx', 'glb', 'gltf'];

/** File names with no extension that are text (mirrors `TEXT_NAMES` in the backend). */
export const TEXT_NAMES = ['makefile', 'dockerfile', 'cmakelists.txt', 'license', 'notice', 'readme', 'changelog', 'authors', 'contributing', 'gitignore', 'gitattributes', 'editorconfig', 'procfile'];

/** MIME types read as text when the extension says nothing. */
export const TEXT_MIME = ['text/plain', 'text/markdown', 'text/csv', 'text/tab-separated-values', 'text/html', 'text/css', 'text/xml', 'text/javascript', 'application/json', 'application/xml', 'application/javascript', 'application/x-yaml', 'application/yaml', 'application/toml'];

const extOf = (name) => {
  const n = String(name || '').toLowerCase();
  const at = n.lastIndexOf('.');
  return at > 0 ? n.slice(at + 1) : '';
};

/** What a file is: 'image', 'text', or null when this stage does not send it (PDF, Office, audio, video, archives, SVG). */
export function kindOf(name, mime) {
  const m = String(mime || '').toLowerCase();
  const ext = extOf(name);
  if (ext && BINARY_EXT.includes(ext)) return null;
  if (ext && IMAGE_EXT.includes(ext)) return 'image';
  if (m.startsWith('image/') && ['image/png', 'image/jpeg', 'image/webp', 'image/gif', 'image/bmp'].includes(m)) return 'image';
  if (ext && TEXT_EXT.includes(ext)) return 'text';
  if (TEXT_MIME.includes(m) || TEXT_NAMES.includes(String(name || '').toLowerCase())) return 'text';
  return null;
}

/** Bytes as a short label: "512 B", "8.2 KB", "1.2 MB". Decimal, like the sizes the rest of the app shows. */
export function sizeLabel(bytes) {
  const b = Math.max(0, Number(bytes) || 0);
  if (b < 1000) return `${Math.round(b)} B`;
  if (b < 1e6) return `${(b / 1e3).toFixed(b < 1e4 ? 1 : 0)} KB`;
  if (b < 1e9) return `${(b / 1e6).toFixed(b < 1e7 ? 1 : 0)} MB`;
  return `${(b / 1e9).toFixed(1)} GB`;
}

/**
 * Why one file cannot be attached, as a catalog key and its parameters (`null` when it can). `f` is the browser's
 * `File` (only `name`, `type` and `size` are read), `vision` whether the running model can see, `count` how many
 * files the message already carries.
 */
export function problemOf(f, { vision = false, count = 0 } = {}) {
  const name = String(f?.name || '');
  const kind = kindOf(name, f?.type);
  if (!kind) return { key: 'chat.attach_unsupported', params: { name } };
  if (count >= ATTACH.count) return { key: 'chat.attach_too_many', params: { count: ATTACH.count } };
  const size = Number(f?.size) || 0;
  if (kind === 'image') {
    if (!vision) return { key: 'chat.pictures_need_a_vision_model', params: {} };
    if (size > ATTACH.image_bytes) return { key: 'chat.attach_too_large', params: { name, size: sizeLabel(size), limit: sizeLabel(ATTACH.image_bytes) } };
  } else if (size > ATTACH.text_bytes) {
    return { key: 'chat.attach_too_large', params: { name, size: sizeLabel(size), limit: sizeLabel(ATTACH.text_bytes) } };
  }
  return null;
}

/** The list with one attachment added, or `list` itself when the message is already full. */
export function addToList(list, att) {
  if (!att || (list || []).length >= ATTACH.count) return list || [];
  return [...(list || []), att];
}

/** The list without the attachment at `index` (an index that is not there changes nothing). */
export function removeAt(list, index) {
  const l = list || [];
  return index >= 0 && index < l.length ? l.filter((_, i) => i !== index) : l;
}

/** Whether only the head of a text file is sent; the composer and the message then say so. */
export const isTruncated = (a) => a?.kind === 'text' && Number(a.size) > ATTACH.include_bytes;

/** The composer's preview chip: a thumbnail for a picture, the name and size for a file, and its remove button. */
export function chipHtml(a, index, h) {
  const face = a.kind === 'image'
    ? `<img class="attach-thumb" src="${h.esc(a.url)}" alt="">`
    : `<span class="attach-glyph">${h.ico('file', true)}</span>`;
  const cut = isTruncated(a) ? ` · ${h.esc(h.t('chat.attachment_truncated', { size: h.size(ATTACH.include_bytes) }))}` : '';
  return `<li class="attach-chip">${face}<span class="attach-text"><span class="attach-name" title="${h.esc(a.name)}">${h.esc(a.name)}</span><span class="t-meta">${h.esc(h.size(a.size))}${cut}</span></span><button type="button" class="icon-btn attach-remove" data-action="chat-unattach" data-i="${index}" aria-label="${h.esc(h.t('chat.attach_remove_named', { name: a.name }))}">${h.ico('close', true)}</button></li>`;
}

/** The chip a finished message keeps for one attachment: the picture itself once, or the file's name and size. */
export function messageHtml(a, h) {
  if (a.kind === 'image') return `<img class="msg-attach-img" src="${h.esc(a.url)}" alt="${h.esc(a.name)}" title="${h.esc(a.name)}">`;
  const cut = isTruncated(a) ? ` · ${h.esc(h.t('chat.attachment_truncated', { size: h.size(ATTACH.include_bytes) }))}` : '';
  return `<span class="chip attach-file">${h.ico('file', true)}<span class="attach-name" title="${h.esc(a.name)}">${h.esc(a.name)}</span><span class="t-meta">${h.esc(h.size(a.size))}${cut}</span></span>`;
}

/** The value one message sends: the attachment as the page holds it, without a copy of its bytes. */
export const wire = (a) => (a.kind === 'image'
  ? { kind: a.kind, name: a.name, size: a.size, mime: a.mime, url: a.url }
  : { kind: a.kind, name: a.name, size: a.size, mime: a.mime, text: a.text });
