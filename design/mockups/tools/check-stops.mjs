// Fails when a Chinese UI string ends with the full stop "。" (owner's decision: titles, labels, hints, toasts and
// error texts have no trailing "。"; a multi-sentence paragraph keeps the "。" between sentences but not at the end).
// Scans the zh-CN catalog, the mockups (app.js, index.src.html), the desktop UI (ui/**) and the Rust strings shown in the UI (src/**).
// A "。" counts as a string end when a quote, backtick or closing tag follows it. Comments are skipped.
// Usage: node tools/check-stops.mjs
import { readFileSync, readdirSync, statSync, existsSync } from 'node:fs';
import { join, dirname, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

const base = join(dirname(fileURLToPath(import.meta.url)), '..');
const repo = join(base, '..', '..');
const skipDir = new Set(['vendor', 'node_modules', 'screenshots', 'target', 'tools']);
const walk = (d) => (existsSync(d) ? readdirSync(d).flatMap((n) => { const p = join(d, n); return statSync(p).isDirectory() ? (skipDir.has(n) ? [] : walk(p)) : /\.(js|mjs|html|rs)$/.test(n) ? [p] : []; }) : []);
const files = [
  join(base, 'app.js'), join(base, 'index.src.html'),
  ...walk(join(repo, 'crates/plinth-desktop/ui')),
  ...walk(join(repo, 'crates/plinth-desktop/src')),
];
// 。 followed by a quote, backtick or closing tag, and not itself a quoted character ('。', "。") or an empty element.
const END = /(?<=[^'"`>]|<\/[a-z]+>)。(?=["'`]|<\/)/g;
let bad = 0;
// The zh-CN catalog holds every UI string of the desktop app: no value ends with a full stop, even behind a closing tag.
// These values end with "。" because the screen continues the paragraph with a hint icon or another sentence after them
// (the key is one half of a sentence pair); the separator itself is "。" by definition.
const CONTINUED = new Set([
  "sep.sentence",
  "assets.models_youve_downloaded_or_imported",
  "assets.plinth_decides_whether_two_files",
  "feedback.if_plinth_is_useful_to",
  "models.choose_the_folder_that_holds",
  "models.runs_smoothly_will_be_slower",
  "monitor.used",
  "onb.existing_model_files_arent_moved",
  "onb.in_your_chat_app_set",
  "onb.plinth_only_reads_this_information",
  "onb.these_are_picked_for_your",
  "settings.copies_everything_you_need_to",
  "studio.identical_files_are_stored_once",
  "tuning.only_this_launch_profile_is"
]);
const cat = JSON.parse(readFileSync(join(repo, 'crates/plinth-desktop/ui/i18n/zh-CN.json'), 'utf8'));
for (const [k, v] of Object.entries(cat)) {
  if (typeof v === 'string' && !CONTINUED.has(k) && /。(\s*<\/[a-z]+>)*\s*$/.test(v)) { bad++; console.log('crates/plinth-desktop/ui/i18n/zh-CN.json  ' + k + '  ' + v.slice(-30)); }
}
for (const f of files) {
  readFileSync(f, 'utf8').split(/\r?\n/).forEach((line, i) => {
    if (/^\s*(\/\/|\/\*|\*|<!--)/.test(line)) return;
    const cut = line.search(/\s\/\/\s/);
    END.lastIndex = 0;
    for (let m; (m = END.exec(line));) {
      if (cut >= 0 && m.index > cut) continue;
      bad++;
      console.log(`${relative(repo, f).replace(/\\/g, '/')}:${i + 1}  ${line.trim().slice(Math.max(0, m.index - line.search(/\S/) - 30), m.index - line.search(/\S/) + 30)}`);
    }
  });
}
console.log(bad ? `\n${bad} Chinese UI string(s) end with "。"` : `check-stops: ok, no Chinese UI string ends with "。" (${files.length} files and the zh-CN catalog)`);
process.exit(bad ? 1 : 0);
