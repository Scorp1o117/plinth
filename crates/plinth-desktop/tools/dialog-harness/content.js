/* Fills each dialog with the content the app itself puts in it (same elements, same classes, same builder shapes):
   confirmBig() -> #dlg-big, confirmDialog() -> #dlg-confirm, infoDialog() -> #dlg-info, the glossary -> #dlg-term,
   the model file chooser -> #dlg-model (JS-built list in the app, approximated here with the same rows). */
const ico = (n, sm) => `<svg class="icon${sm ? ' sm' : ''}" aria-hidden="true" focusable="false"><use href="vendor/sprite.svg#i-${n}"/></svg>`;
const PATH = 'D:\\Models\\Qwen4-35B-Instruct-Q4_K_M\\Qwen4-35B-Instruct-Q4_K_M-00001-of-00009.gguf';
const SHORT_PATH = 'D:\\模型\\qwen4-35b-q4_k_m\\Qwen4-35B-Instruct-Q4_K_M-00002-of-00009.gguf';

// the "continue download" big confirm: what confirmBig() puts in #dlg-big for a 22 GB download that needs conversion
const kv = [
  ['要下载', '22.11 GB（22,110,000,000 字节）'],
  ['要写入（转换后的文件）', '30.42 GB（30,420,000,000 字节）'],
  ['位置', `D 盘（${PATH}）`],
  ['D 盘剩余空间', '184.33 GB（184,330,000,000 字节）'],
  ['完成后大约剩余', '131.80 GB（131,800,000,000 字节）'],
  ['安全上限', '超过 30.42 GB 会自动停下（30,420,000,000 字节）'],
];
const reasons = [
  ['warning', '要下载 22.11 GB，写入 30.42 GB，约 30 到 45 分钟，取决于网速。中途取消会保留已下载的部分，下次从这里接着来。'],
  ['warning', `写入位置是 ${PATH}，这个盘还要留出 30.42 GB，不然转换会在中途停下并删掉没写完的文件。`],
];

document.querySelector('#db-t').textContent = '这是一个大动作';
document.querySelector('#db-intro').textContent = '开始之前先看一下下面的体积和位置。没经过你确认，Plinth 不会开始大的下载或转换。';
document.querySelector('#db-kv').innerHTML = kv.map(([k, v]) => `<dt>${k}</dt><dd>${v}</dd>`).join('');
document.querySelector('#db-reasons').innerHTML = reasons.map(([i, s]) => `<li>${ico(i, true)}<span>${s}</span></li>`).join('');
document.querySelector('#db-ok').textContent = '确认并开始';
document.querySelector('#db-cancel').textContent = '取消，什么都不做';

// the guard confirm (confirmDialog): a short question, a code block with a path, a note
document.querySelector('#dc-t').textContent = '确认继续下载？';
document.querySelector('#dc-body').innerHTML = `
  <p>要下载 22.11 GB，写入 30.42 GB，约 30 到 45 分钟。</p>
  <dl class="kv">
    <dt>位置</dt><dd>${SHORT_PATH}</dd>
    <dt>剩余空间</dt><dd>184.33 GB（184,330,000,000 字节）</dd>
  </dl>
  <div class="code">${SHORT_PATH}\nhttps://huggingface.co/SC117/Qwen4-35B-Instruct-GGUF/resolve/main/Qwen4-35B-Instruct-Q4_K_M-00001-of-00009.gguf?download=true</div>
  <p class="t-meta">下载和转换都会按上面的体积进行，不会超过安全上限。</p>`;
document.querySelector('#dc-ok').textContent = '确认并开始';
document.querySelector('#dc-cancel').textContent = '取消';

// the info dialog: a notice with a long URL, a code block and a list
document.querySelector('#di-t').textContent = '本地 API 地址';
document.querySelector('#di-body').innerHTML = `
  <p>其它应用用下面这个地址，不需要联网，也不经过任何服务器。</p>
  ${ico('copy', false)}
  <div class="code">http://127.0.0.1:8080/v1/chat/completions?model=Qwen4-35B-Instruct-Q4_K_M-00001-of-00009.gguf</div>
  <dl class="kv"><dt>模型 ID</dt><dd>Qwen4-35B-Instruct-Q4_K_M-00001-of-00009.gguf</dd><dt>端口</dt><dd>8080</dd></dl>
  <p class="t-meta">如果这个端口被别的程序占用，Plinth 会自动换一个，地址以页面顶部的状态条为准。</p>`;
document.querySelector('#di-foot').innerHTML = '<button class="btn btn-ghost">关闭</button><button class="btn btn-primary">打开 API 文档</button>';

// the glossary dialog ("what is this?")
document.querySelector('#term-t').textContent = '量化（Q4_K_M）';
document.querySelector('#term-short').textContent = '把模型里每个权重从 16 位压到 4 位左右，体积小了四分之三，速度和显存占用都跟着下来，回答的质量基本不变。';
document.querySelector('#term-long').textContent = 'K 是分组的方式，M 是中间那几种精度里最平衡的一档。同一份权重压得越狠，需要的显存越少，答案也越容易偏离原版。22 GB 的 Q4_K_M 在 16 GB 显存的卡上放得下，Q8_0 放不下。转换本身要写 30.42 GB，所以要确认盘上还留着这些空间。';

// the model file chooser (#dlg-model, class="wide"): a list, built in the app by js/screens/models.js
const files = [
  ['Qwen4-35B-Instruct-Q4_K_M-00001-of-00009.gguf', '2.46 GB', '已下载'],
  ['Qwen4-35B-Instruct-Q4_K_M-00002-of-00009.gguf', '2.46 GB', '已下载'],
  ['Qwen4-35B-Instruct-Q4_K_M-00003-of-00009.gguf', '2.46 GB', '未下载'],
  ['Qwen4-35B-Instruct-Q4_K_M-00004-of-00009.gguf', '2.46 GB', '未下载'],
  ['Qwen4-35B-Instruct-Q4_K_M-00005-of-00009.gguf', '2.46 GB', '未下载'],
  ['Qwen4-35B-Instruct-Q4_K_M-00006-of-00009.gguf', '2.46 GB', '未下载'],
  ['Qwen4-35B-Instruct-Q4_K_M-00007-of-00009.gguf', '2.46 GB', '未下载'],
  ['Qwen4-35B-Instruct-Q4_K_M-00008-of-00009.gguf', '2.46 GB', '未下载'],
  ['Qwen4-35B-Instruct-Q4_K_M-00009-of-00009.gguf', '2.46 GB', '未下载'],
];
document.querySelector('#dlg-model').innerHTML = `<div class="in">
  <div class="dm-head"><div class="grow"><p class="t-eyebrow">文件</p><h2 class="t-section" id="dm-t">Qwen4-35B-Instruct · Q4_K_M</h2></div><span class="badge sage">9 个文件</span></div>
  <div class="file-list">${files.map(([n, s, st]) => `<div class="row"><div class="grow"><div class="t-item">${n}</div><div class="t-meta">${s} · ${SHORT_PATH}</div></div><div class="tail"><span class="badge ${st === '已下载' ? 'sage' : 'line'}">${st}</span></div></div>`).join('')}</div>
  <div class="foot"><button class="btn btn-ghost" data-action="dlg-close" data-dlg="dlg-model">关闭</button><button class="btn btn-primary">下载全部</button></div>
</div>`;

const want = new URLSearchParams(location.search).get('d') || 'dlg-big';
const dlg = document.getElementById(want);
dlg.showModal();
// the app focuses its safe button after openDlg() (js/util.js: confirmBig -> #db-cancel, confirmDialog -> #dc-cancel), and
// that focus is what decides where the dialog's own scroll lands, so the harness does it too
if (want === 'dlg-big') document.querySelector('#db-cancel').focus();
if (want === 'dlg-confirm') document.querySelector('#dc-cancel').focus();
