# Plinth 品牌与图标（Basalt Period 版）

在 Gemini酱 品牌包（「P 站在底座上」，赤陶 + 玄武岩双版）的基础上，按 `DESIGN.md` 的 Basalt Period 改成和界面一致的样子。概念不变：一个 P 立在 plinth（底座）上。打开 `preview.html` 可以看全部素材。

## 改了什么

| Gemini酱 原版 | 现在 | 原因 |
|---|---|---|
| 赤陶红主色 `#A83C1D`，橙色指示灯 `#F26B3A` | 去掉。只用玄武岩黑、白、徽章灰 | Basalt Period 几乎无彩色，颜色只出现在内容徽章上 |
| 2.5D 立体 P，45° 切角，多层渐变面 | 平面双色徽标：白 P + 灰底座，中间留一道缝露出底色 | 对应 DESIGN.md 里 slab 上的「平面双色徽标 + 一道黑色细节线」 |
| 图标底板：赤陶渐变 / 黑曜石渐变 | slab 版：右上 `#030303` → 左下 `#3A3B3C` 斜向渐变，就是界面里那块黑色主卡；pebble 版：白底 + 墨色 P | 图标就是界面里唯一那块深色 slab |
| 字标 `PLINTH`，大写切角 | `plinth.`，小写、粗、收紧、以句点结尾，用笔画几何拼成，不依赖字体 | 和界面所有页面标题（`workspace.`、`准备。`）同一个口吻 |
| 运行中靠橙色灯表示 | 托盘图标：空闲时底座是描边，运行中底座实心 | DESIGN.md：状态用实心/描边和文字表达，不用红绿橙 |
| 红/绿/琥珀语义色 | 不用 | 同上 |
| 单独的 brand tokens | 不另立。所有颜色取自 `design/tokens/tokens.json` | 只保留一份统一 Token |
| 横幅：深色科技面板 + 大写等宽文案 | 雾灰纸面 + 一块 slab + 白色 pebble 卡 + 柔和药丸徽章（颜色按含义：STABLE 鼠尾草、NATIVE 雾蓝、BETA / LAB 薰衣草，和界面里的角标规则一致） | 同一套界面语言 |

偏离 DESIGN.md（负责人的决定）：横幅上的徽章从半圆拱形改成全圆药丸，填色按含义（sage 就绪 / 稳定，mist 信息，sand 警告，lavender 测试版 / 实验，rose 错误），和界面里的角标规则一致，详见 `design/mockups/README.md` 的偏离 5。

Gemini酱 原版里「Multi-GPU · 1M Context」之类还没做出来的能力，横幅里没有写。

## 文件

| 文件 | 用途 |
|---|---|
| `icons/plinth-app-slab.svg` | 默认应用图标：安装包、桌面快捷方式、头像 |
| `icons/plinth-app-slab-edge.svg` | slab 加一圈夜间细边，放在深色背景上用 |
| `icons/plinth-app-pebble.svg` | 白色版，深色任务栏或深色页面上黑图标看不清时用 |
| `icons/plinth-mark-small-{slab,pebble}.svg` | 16–32 px 专用小标：笔画加粗，底座留缝，按 32 网格对齐 |
| `icons/plinth-tray-idle.svg` / `plinth-tray-running.svg` | 托盘，`currentColor` 单色 |
| `icons/favicon.svg` | 网页图标，浏览器深色模式下自动加细边 |
| `lockups/plinth-lockup-{light,dark}.svg` | 图标 + 字标 + 标语 |
| `lockups/plinth-wordmark.svg` | 单独字标 `plinth.` |
| `lockups/github-social-banner.svg` | GitHub 社交预览图 1280×640 |
| `png/{slab,pebble}-{16…1024}.png` | 16/24/32 用小标，48 起用完整图标；透明背景 |
| `ico/plinth-{slab,pebble}.ico` | Windows 图标，含 16/24/32/48/64/128（32 位 BMP）和 256（PNG） |

## 几何

- 画板 512×512，圆角 `rx=116`（22.6%）。
- P：竖笔 64，碗部 60，位于 y 96–352；底座 288×56，圆角 16，位于 y 360–416；两者间 8 的缝。整体视觉居中。
- 小标：32 网格，竖笔和碗部都是 4，底座 20×4，与 P 间隔 1。
- 不加投影，不改成彩色，不拉伸。

## 怎么重新生成

```powershell
node design/brand/tools/build-brand.mjs                                  # 由 tokens.json 生成全部 SVG
powershell -ExecutionPolicy Bypass -File design/brand/tools/render.ps1   # Edge 无头渲染 PNG，打包 ICO
```

## 用法

```html
<link rel="icon" type="image/svg+xml" href="/icons/favicon.svg" />
<link rel="icon" type="image/x-icon" href="/ico/plinth-slab.ico" />
```

```html
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="design/brand/lockups/plinth-lockup-dark.svg" />
  <img alt="Plinth by SC117" src="design/brand/lockups/plinth-lockup-light.svg" width="320" />
</picture>
```

字标是几何笔画，不是字体；标语和横幅文字用系统字体（Segoe UI），所以以 PNG 版本为准。
