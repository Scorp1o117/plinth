// Checks the mock gateway the way a chat app would: /v1/models, then a JSON and an SSE chat completion.
import { launch } from './drive.mjs';
const app = await launch();
const { page } = app;
await page.waitForTimeout(1800);
const B = 'http://127.0.0.1:17870/v1';
const pre = await fetch(`${B}/models`).then((r) => r.json());
console.log('models while stopped:', JSON.stringify(pre));
await page.evaluate(async () => {
  const { api } = window.__plinth;
  await api.start('Qwen/Qwen2.5-0.5B-Instruct-GGUF', 'Qwen2.5-0.5B-Instruct-Q8_0.gguf', 'llama_cpp', null);
});
await page.waitForFunction(() => window.__plinth.S.instance.state === 'running', null, { timeout: 20000 });
const models = await fetch(`${B}/models`).then((r) => r.json());
console.log('models:', JSON.stringify(models));
const j = await fetch(`${B}/chat/completions`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ model: models.data[0].id, messages: [{ role: 'user', content: '你好' }] }) });
const jb = await j.json();
console.log('json:', j.status, jb.choices?.[0]?.message?.content?.slice(0, 40), JSON.stringify(jb.usage));
const s = await fetch(`${B}/chat/completions`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ model: models.data[0].id, stream: true, messages: [{ role: 'user', content: '你好' }] }) });
const txt = await s.text();
console.log('sse:', s.status, s.headers.get('content-type'), 'chunks', (txt.match(/^data: /gm) || []).length, 'ends with [DONE]:', txt.trim().endsWith('data: [DONE]'));
const bad = await fetch(`${B}/nope`);
console.log('404 shape:', bad.status, (await bad.text()).slice(0, 80));
console.log(app.logs.join('\n') || 'no console output');
await app.close();
