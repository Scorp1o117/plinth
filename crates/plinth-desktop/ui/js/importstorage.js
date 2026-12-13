// Local folder import never copies model data. The preview describes that policy rather
// than guessing from drive letters; the receipt uses the runtime's recorded placement.
import { escHtml, fmtBytes, t } from './i18n.js';

const line = (text, title = false) => `<p class="${title ? 't-item' : 't-meta'}">${escHtml(text)}</p>`;
const size = (bytes) => bytes < 1e6 ? `${bytes} B` : fmtBytes(bytes);

export function importStorageHtml(result) {
  if (!result?.candidates?.length) return '';
  if (result.error) return line(t('models.import_storage_unknown'));
  const rows = [line(t(result.added ? 'models.import_storage_no_copy' : 'models.import_storage_expected'), true)];
  if (!result.added) {
    rows.push(line(t('models.import_storage_preview')));
  } else {
    const reports = result.imported;
    // Mock and older responses may not carry per-model placement. Do not present a
    // missing result as zero bytes referenced, or infer it from the scan.
    if (Array.isArray(reports) && reports.length && reports.every((r) => r &&
        [r.bytes_total, r.bytes_linked, r.bytes_referenced].every((n) => Number.isSafeInteger(n) && n >= 0) &&
        r.bytes_total === r.bytes_linked + r.bytes_referenced)) {
      const linked = reports.reduce((sum, r) => sum + r.bytes_linked, 0);
      const referenced = reports.reduce((sum, r) => sum + r.bytes_referenced, 0);
      if (linked) rows.push(line(t('models.import_storage_linked', { size: size(linked) })));
      if (referenced) {
        rows.push(line(t('models.import_storage_referenced', { size: size(referenced) })));
      } else if (linked && reports.every((r) => r.source_independent === true) &&
          (!result.selected?.length || result.selected.every((id) => reports.some((r) => r.id === id)))) {
        rows.push(line(t('models.import_storage_independent')));
      } else {
        rows.push(line(t('models.import_storage_unknown')));
      }
    } else {
      rows.push(line(t('models.import_storage_unknown')));
    }
    if (result.refreshed) rows.push(line(t('models.import_storage_refreshed')));
  }
  return `<div class="stack" id="import-storage" role="status">${rows.join('')}</div>`;
}
