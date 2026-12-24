// Plain-language explanations. Every jargon word in the UI links here through the "What is this?" hint.
// The words are in the catalogs (glossary.<id>.name/short/long, faq.<n>.q/a): this file only lists the ids.
import { t } from './i18n.js';

const IDS = ["model","quant","gguf","vram","ram","context","engine","mirror","hash","params","kv","moe","offload","api","byok","toks","hardlink","derived","verified","vramuse","prefill","decode","ttft","ctxuse","lan","accesskey","firewall"];
const FAQ_COUNT = 9;

export const TERMS = IDS.map((id) => ({
  id,
  get name() { return t(`glossary.${id}.name`); },
  get short() { return t(`glossary.${id}.short`); },
  get long() { return t(`glossary.${id}.long`); },
}));

/** [question, answer] pairs, worded in the current language each time the list is read. */
export const faq = () => Array.from({ length: FAQ_COUNT }, (_, i) => [t(`faq.${i + 1}.q`), t(`faq.${i + 1}.a`)]);
