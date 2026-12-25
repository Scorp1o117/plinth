// The page works without this file. It adds English, the copy buttons and the moving scenes.
// The fields in double braces are filled at deployment by scripts/render-release-site.mjs, see docs/release-site.md.
// It has no top-level import, so the deployment's `node --check` accepts it on any Node version.

const RELEASE = {
  version: '{{VERSION}}',
  windows: {
    url: 'https://github.com/Scorp1o117/plinth/releases/download/v{{VERSION}}/Plinth_{{VERSION}}_x64-setup.exe',
    size: '{{WINDOWS_SIZE}}',
    sha256: '{{WINDOWS_SHA256}}'
  },
  deb: {
    url: 'https://github.com/Scorp1o117/plinth/releases/download/v{{VERSION}}/Plinth_{{VERSION}}_amd64.deb',
    size: '{{DEB_SIZE}}'
  },
  appimage: {
    url: 'https://github.com/Scorp1o117/plinth/releases/download/v{{VERSION}}/Plinth_{{VERSION}}_amd64.AppImage',
    size: '{{APPIMAGE_SIZE}}'
  }
};

const META = {
  zh: [document.title, document.querySelector('meta[name=description]').content],
  en: ['Plinth: run large models on your own PC',
    'Plinth is an open-source desktop app for Windows and Linux. It tells you whether a large language model will run on your PC, then downloads it, starts it and connects your chat apps and coding assistants.']
};

const EN = {
  skip: 'Skip to content',
  copy: 'Copy',
  nav: 'Main',
  'nav.plug': 'Connect apps',
  'nav.check': 'Check first',
  'nav.engines': 'Engines',
  'nav.support': 'Support',

  'hero.alt': 'A shaft of daylight falls on a basalt plinth',
  'hero.slab': 'The chosen model becomes a block of stone and lands on the plinth',
  'hero.title': 'Ready when<br>your model is',
  'hero.lead': 'Plinth runs large models on your own PC, and keeps them steady. Pick one and it tells you whether it will run, then downloads it, starts it and connects your apps.',
  'hero.put': 'Pick one and set it down',
  'hero.chips': 'Put a model on the plinth',

  'plug.title': 'Connect once<br>Swap models freely',
  'plug.body': 'Chat apps and coding assistants connect to Plinth. Change the model later and they need no changes. Click an icon to switch, or pluck the threads.',
  'plug.alt': 'Threads from six apps plug into the six letters of plinth, and one runs from the p to the current model',
  'plug.apps': 'Apps',
  'plug.models': 'Models',

  'check.title': 'Read the header<br>Then decide',
  'check.body': 'A model can be tens of gigabytes. Plinth reads only the header at the very start of the file and tells you whether your graphics card can run it. If the connection drops, the download picks up where it stopped.',
  'check.go': 'Read the header',
  'check.again': 'Start over',
  'check.idle': 'Each square is a small piece of the file. None are downloaded yet.',

  'engines.title': 'Swap the engine<br>Keep the model',
  'engines.body': 'Plinth recommends an engine for your graphics card, and you can choose another. After an update it runs a start-up test first. If that fails, you stay on the old version. Speech to text, text to speech and image generation are on the way.',
  'engines.alt': 'A new engine slides in from the right and pushes the old one out while the model on top stays put',
  'engines.group': 'Engines',
  'engines.soon': 'Coming soon',
  'engines.asr': 'Speech<br>to text',
  'engines.tts': 'Text<br>to speech',
  'engines.image': 'Image<br>generation',
  'engines.more': 'More',

  'show.title': 'Open it and go<br>No commands',
  'show.body': 'Chat right in the app. Each reply shows its time to first token and its speed, with generation controls alongside. This is a real screenshot.',
  'show.alt': 'The Plinth chat page: two questions and answers, each reply with its time to first token and speed, and generation controls on the right',

  'home.title': 'Your data stays<br>on this PC',
  'home.body': 'No telemetry. Only this PC can connect by default, and the source is public on GitHub. Stir the dots on the screen and see if any get out.',

  'support.title': 'Add a stone<br>to the plinth',
  'support.body': 'Plinth is made by SC117. It is free and open source, and will stay that way. If it is useful to you, you can chip in. Entirely optional.',
  'support.alt': 'Stones stacked on the plinth. Click to add one.',
  'support.afdian': 'Afdian',
  'support.more': 'Other ways, and thanks',
  'support.add': 'Add a stone',
  'support.idle': 'Just for fun. It costs nothing.',

  'end.title': 'Set down your<br>first model',
  'end.windows': `Windows installer<span>${RELEASE.windows.size}, no admin rights needed</span>`,
  'end.note': 'For Windows 10/11 x64, Ubuntu 24.04 or newer and Debian 13 or newer. An NVIDIA card is recommended. There is no macOS version yet.',

  'verify.title': 'Verify the installer',
  'verify.small': 'SHA-256 {{SHORT_SHA256}}',
  'verify.body': 'The installer has no Windows code signature yet, so SmartScreen may warn you the first time. Compare the SHA-256 first. If it matches, choose “More info”, then “Run anyway”.',
  'verify.how': 'Open PowerShell in your download folder and compute the value of your copy:',
  'verify.link': `Checksums for the Linux packages are on the ${RELEASE.version} release page`,

  'linux.title': 'Install on Linux',
  'linux.small': 'Commands for .deb and AppImage',
  'linux.deb': 'On Ubuntu and Debian use the .deb. It brings its runtime dependencies.',
  'linux.appimage': 'On other distributions use the AppImage. There is nothing to install, but running it directly needs FUSE.',
  'linux.fuse': 'Without FUSE, add one option:',

  'req.title': 'System requirements',
  'req.small': 'System, graphics card and glibc',
  'req.windows': 'Windows 10 or 11, x64. Installs for the current user only, no admin rights needed.',
  'req.linux': 'x86_64 with glibc 2.39 or newer: Ubuntu 24.04, Debian 13 and later.',
  'req.gpu.name': 'Graphics',
  'req.gpu': 'NVIDIA is recommended. AMD, Intel and processor-only PCs can try it too. Speed depends on the hardware.',
  'req.mac': 'Not yet.',

  'connect.title': 'Connect an app',
  'connect.small': 'Setup guides for six apps',
  'connect.body': 'Copy the address shown in Plinth Studio. In your app, add an OpenAI-compatible provider, paste the address and enter plinth as the key. Claude Code uses the Anthropic API, so its setup is slightly different.',
  'connect.web': 'Hosted web versions, such as LobeHub in the cloud, usually cannot reach an address on your PC. Use the desktop app or a copy running on this machine.',
  'connect.claude': 'https://github.com/Scorp1o117/plinth/blob/main/README.md#connect-your-apps',

  'cli.title': 'Command line and coding assistants',
  'cli.small': 'The plinth command comes with the app',
  'cli.body': 'If you would rather not open a window, use the plinth command. It shares the model library and settings with the desktop app. Add --json for stable JSON that scripts and coding assistants can read.',
  'cli.hw': 'See what hardware this PC has',
  'cli.probe': 'Check whether a model will run, without downloading it',
  'cli.download': 'Rehearse a download without writing any files',
  'cli.run': 'Start a model, and unload it when you are done',
  'cli.path': 'On Windows, plinth.exe is in the install folder and Settings can add it to your PATH. The .deb puts it on the PATH for you. The AppImage does not.',
  'cli.skill': 'Guide for coding assistants',
  'cli.docs': 'Full command reference',

  'limits.title': 'Tested hardware and limits',
  'limits.small': 'Engines, Linux and LAN sharing',
  'limits.engines': 'Strata, PolyStrata and Basalt have only been run for real on one RTX 5070 Ti 16 GB, with Qwen4-35B-A3B. You can try other models and cards, and Plinth warns you before it starts.',
  'limits.disk': 'Engines are downloaded when you need them. The first Basalt conversion takes about 37 GB of disk. Strata takes about 25 GB and 60 minutes. Both ask you first.',
  'limits.estimate': 'Video memory and speed are estimates. Downloads cannot be speed-limited yet.',
  'limits.linux': 'The Linux version was tested on Ubuntu 24.04 in WSL2. Other distributions and bare-metal PCs have not been tested.',
  'limits.lan': 'LAN sharing is off by default. When on, it accepts private network addresses only and is not encrypted, so keep it off the public internet.',
  'limits.release': `${RELEASE.version} release notes`,
  'limits.security': 'Security notes',
  'limits.updates': 'How updates work',
  'limits.licenses': 'Icon and font licenses',

  footer: 'Footer',
  'footer.releases': 'Releases',
  'footer.issues': 'Report a problem'
};

async function start() {
  const [{ $ }, { applyLang, isEn, onLang, pick }] = await Promise.all([import('./js/scene.js'), import('./js/lang.js')]);

  // ---------- language
  const toggle = $('lang');
  function language() {
    [document.title, document.querySelector('meta[name=description]').content] = META[isEn() ? 'en' : 'zh'];
    document.querySelector('link[rel=canonical]').href = 'https://plinth.sc117.org/' + pick('', '?lang=en');
    toggle.textContent = pick('English', '中文');
    toggle.lang = toggle.hreflang = pick('en', 'zh-CN');
    toggle.href = pick('?lang=en', '?lang=zh');
  }
  onLang(language);
  toggle.addEventListener('click', e => {
    if (e.ctrlKey || e.metaKey || e.shiftKey) return;
    e.preventDefault();
    const lang = isEn() ? 'zh' : 'en', url = new URL(location);
    document.documentElement.dataset.lang = lang;
    try { localStorage.setItem('plinth-lang', lang); } catch { /* private mode */ }
    // a ?lang= left in the address would win over the choice on the next visit
    if (url.searchParams.has('lang')) {
      url.searchParams.set('lang', lang);
      history.replaceState(null, '', url);
    }
    applyLang(EN);
  });

  // ---------- the first download button matches the visitor's system
  const linux = /Linux/.test(navigator.userAgent) && !/Android/.test(navigator.userAgent);
  const firstDownloads = () => (linux ? [
    [RELEASE.deb, pick('下载 Linux .deb', 'Download Linux .deb'), true],
    [RELEASE.appimage, 'AppImage']
  ] : [[RELEASE.windows, pick('下载 Windows 版', 'Download for Windows'), true]]);
  onLang(() => {
    $('gets').innerHTML = firstDownloads().map(([file, label, version]) =>
      `<a class="get" href="${file.url}">${label} <span>${version ? RELEASE.version + pick('，', ', ') : ''}${file.size}</span></a>`).join('');
  });

  // ---------- copy buttons
  function copyFrom(button, text) {
    button.addEventListener('click', async () => {
      let done = true;
      try { await navigator.clipboard.writeText(text); } catch { done = false; }
      if (!done) getSelection().selectAllChildren(button.previousElementSibling);
      button.textContent = done ? pick('已复制', 'Copied') : pick('请按 Ctrl+C', 'Press Ctrl+C');
      clearTimeout(button.timer);
      button.timer = setTimeout(() => { button.textContent = pick('复制', 'Copy'); }, 1800);
    });
  }
  document.querySelectorAll('[data-copy]').forEach(b => copyFrom(b, b.dataset.copy));
  copyFrom($('copy-sha'), RELEASE.windows.sha256);

  // ---------- a link to a fold opens it
  function openFold() {
    const el = location.hash.length > 1 && $(decodeURIComponent(location.hash.slice(1)));
    if (el?.tagName !== 'DETAILS' || el.open) return;
    el.open = true;
    el.scrollIntoView();
  }
  addEventListener('hashchange', openFold);

  applyLang(EN);
  document.documentElement.classList.add('ready');
  openFold();
  for (const name of ['hero', 'plug', 'check', 'engines', 'show', 'home', 'support']) import(`./js/${name}.js`);
}

// without the modules, fall back to the page as it reads without JavaScript
start().catch(error => {
  document.documentElement.classList.remove('js');
  console.error(error);
});
