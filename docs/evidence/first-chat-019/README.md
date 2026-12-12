# First chat in Plinth 0.1.9

These images show the desktop WebView2 app with the demo backend and synthetic library, instance, running options and task events. Chat captures use two sample replies with synthetic engine timings. The separate interaction test below exercised the mock stream without these fixtures. Each link opens a full-size PNG. The baseline is eff2b7d9. Its default demo gateway port was occupied. The new captures use a separate loopback port. Gateway state and timestamps vary independently of the interface changes.

| Screen | Before | Chinese, light | English, dark |
| --- | --- | --- | --- |
| empty 1600x900 | [before](empty-1600x900-before.png) | [zh](empty-1600x900-zh.png) | [en](empty-1600x900-en.png) |
| selected 1600x900 | — | [zh](selected-1600x900-zh.png) | [en](selected-1600x900-en.png) |
| transfer 1600x900 | — | [zh](transfer-1600x900-zh.png) | [en](transfer-1600x900-en.png) |
| running 1600x900 | [before](running-1600x900-before.png) | [zh](running-1600x900-zh.png) | [en](running-1600x900-en.png) |
| chat 1600x900 | — | [zh](chat-1600x900-zh.png) | [en](chat-1600x900-en.png) |
| error 1600x900 | — | [zh](error-1600x900-zh.png) | [en](error-1600x900-en.png) |
| models 1600x900 | [before](models-1600x900-before.png) | [zh](models-1600x900-zh.png) | [en](models-1600x900-en.png) |
| downloads-active 1600x900 | [before](downloads-active-1600x900-before.png) | [zh](downloads-active-1600x900-zh.png) | [en](downloads-active-1600x900-en.png) |
| failures 1600x900 | — | [zh](failures-1600x900-zh.png) | [en](failures-1600x900-en.png) |
| empty 860x900 | [before](empty-860x900-before.png) | [zh](empty-860x900-zh.png) | [en](empty-860x900-en.png) |
| selected 860x900 | — | [zh](selected-860x900-zh.png) | [en](selected-860x900-en.png) |
| transfer 860x900 | — | [zh](transfer-860x900-zh.png) | [en](transfer-860x900-en.png) |
| running 860x900 | [before](running-860x900-before.png) | [zh](running-860x900-zh.png) | [en](running-860x900-en.png) |
| chat 860x900 | — | [zh](chat-860x900-zh.png) | [en](chat-860x900-en.png) |
| error 860x900 | — | [zh](error-860x900-zh.png) | [en](error-860x900-en.png) |
| models 860x900 | [before](models-860x900-before.png) | [zh](models-860x900-zh.png) | [en](models-860x900-en.png) |
| downloads-active 860x900 | [before](downloads-active-860x900-before.png) | [zh](downloads-active-860x900-zh.png) | [en](downloads-active-860x900-en.png) |
| failures 860x900 | — | [zh](failures-860x900-zh.png) | [en](failures-860x900-en.png) |
| startup 860x900 | — | [zh](startup-860x900-zh.png) | [en](startup-860x900-en.png) |

## Chat layout reference

The [wide](chat-1600x900-reference.png) and [narrow](chat-860x900-reference.png) HTML references come from e18e5cc. The desktop retains its navigation and real model controls. Generation controls follow the conversation on narrow windows. Stats below each assistant answer reflect that request alone. A dash means unavailable, and ≈ marks a local estimate. The totals include input and completion for that request.

## Settings, Monitor, Engines and Help

The reference is the standalone HTML at e18e5cc. The previous desktop captures are from deac97f2. Settings keeps existing controls in six disclosure groups with keyboard navigation. The project images show the section only, excluding the local data path in General. The demo build uses sample about information, project links and request history for these captures. No login, Star, external link, update or setting was submitted. The monitor still shows unavailable hardware measurements as unknown. The tutorial itself was left intact.

| Surface | HTML | Previous desktop | Chinese, light | English, dark |
| --- | --- | --- | --- | --- |
| settings 1600 | [reference](settings-1600x900-reference.png) | [previous](settings-1600x900-previous.png) | [zh](settings-1600x900-zh.png) | [en](settings-1600x900-en.png) |
| project 1600 | — | — | [zh](project-1600x900-zh.png) | [en](project-1600x900-en.png) |
| monitor 1600 | [reference](monitor-1600x900-reference.png) | [previous](monitor-1600x900-previous.png) | [zh](monitor-1600x900-zh.png) | [en](monitor-1600x900-en.png) |
| engines 1600 | [reference](engines-1600x900-reference.png) | [previous](engines-1600x900-previous.png) | [zh](engines-1600x900-zh.png) | [en](engines-1600x900-en.png) |
| help 1600 | [reference](help-1600x900-reference.png) | [previous](help-1600x900-previous.png) | [zh](help-1600x900-zh.png) | [en](help-1600x900-en.png) |
| settings 860 | [reference](settings-860x900-reference.png) | [previous](settings-860x900-previous.png) | [zh](settings-860x900-zh.png) | [en](settings-860x900-en.png) |
| project 860 | — | — | [zh](project-860x900-zh.png) | [en](project-860x900-en.png) |
| monitor 860 | [reference](monitor-860x900-reference.png) | [previous](monitor-860x900-previous.png) | [zh](monitor-860x900-zh.png) | [en](monitor-860x900-en.png) |
| engines 860 | [reference](engines-860x900-reference.png) | [previous](engines-860x900-previous.png) | [zh](engines-860x900-zh.png) | [en](engines-860x900-en.png) |
| help 860 | [reference](help-860x900-reference.png) | [previous](help-860x900-previous.png) | [zh](help-860x900-zh.png) | [en](help-860x900-en.png) |

## Import focus and preparation

The Windows WebView2 proof uses the mock backend with normal animations. It tests instant recommendations, then holds the response until the user has typed a path. The input keeps the path, caret and focus. The input, folder picker and check button must all be visible and hit-testable before Tab or scrolling.

The proof starts the first recommended model once. It measures the primary button before clicking and after completion, without intervening scroll. The button stays within two CSS pixels of its original top-left corner and opens an enabled chat composer. The mock receives one prepare request. The test also checks that each file and badge occupy separate space, including the reuse state. Only the last capture in each row scrolls to the file list.

| Window | Language | Delayed results | Before start | After launch | File list |
| --- | --- | --- | --- | --- | --- |
| 860×900 at 150% | Chinese, light | [Import](import-860x900-150-zh-CN.png) | [Prepare](prepare-860x900-150-zh-CN.png) | [Chat action](ready-860x900-150-zh-CN.png) | [Reuse](reuse-860x900-150-zh-CN.png) |
| 860×900 at 150% | English, dark | [Import](import-860x900-150-en.png) | [Prepare](prepare-860x900-150-en.png) | [Chat action](ready-860x900-150-en.png) | [Reuse](reuse-860x900-150-en.png) |
| 860×900 at 100% | Chinese, light | [Import](import-860x900-100-zh-CN.png) | [Prepare](prepare-860x900-100-zh-CN.png) | [Chat action](ready-860x900-100-zh-CN.png) | [Reuse](reuse-860x900-100-zh-CN.png) |
| 860×900 at 100% | English, dark | [Import](import-860x900-100-en.png) | [Prepare](prepare-860x900-100-en.png) | [Chat action](ready-860x900-100-en.png) | [Reuse](reuse-860x900-100-en.png) |
| 1600×900 at 100% | Chinese, light | [Import](import-1600x900-100-zh-CN.png) | [Prepare](prepare-1600x900-100-zh-CN.png) | [Chat action](ready-1600x900-100-zh-CN.png) | [Reuse](reuse-1600x900-100-zh-CN.png) |
| 1600×900 at 100% | English, dark | [Import](import-1600x900-100-en.png) | [Prepare](prepare-1600x900-100-en.png) | [Chat action](ready-1600x900-100-en.png) | [Reuse](reuse-1600x900-100-en.png) |

Run `node tools/proof-first-chat-019.mjs` from the desktop crate with the mock build and scratch environment below. The proof uses ports 19658 and 19659 and writes PNGs to `$PLINTH_WORK/tmp/first-chat-019`. It uses CDP device metrics for the 150% case, with a verified 573×600 CSS viewport and device pixel ratio 1.5. It does not change Windows display scaling.

## Checks

- Both Windows builds completed with the locked dependency set. Only the mock build ran. The production backend was compiled in the dev profile.
- All 275 Node tests passed, including the new running-instance, planning race and double-press cases. Both catalogs passed check-i18n. The earlier baseline passed 9 Rust chat tests and 60 route checks per language.
- Each theme and locale pair passed the row and control fit audits at both widths with reduced motion. Enter opened discovery, downloads and chat from Studio. Launch parameters opened and returned. Enter in the library search field opened discovery with the query intact. Stop was cancelled and task details were dismissed with Escape.
- A separate isolated mock session used the real controls without seeding the page. Discovery, prepare and start, two completed replies with independent statistics, clearing chat, confirmed stop and restart passed at 860×900.
- The text inset audit caught 40 metric and badge spacing violations on the pre-fix 1600×900 build. The updated controls passed at both widths in both languages.
- No real download, engine launch, inference, or live service interruption was tested. The parameter redesign is pending integration.

## Reproduction

From the desktop crate, build with `cargo build --locked --features "custom-protocol mock-backend"`. Point `PLINTH_PLAYWRIGHT_FROM` at a package.json beside a node_modules containing playwright-core and set `PLINTH_WORK` to a scratch folder. Run `node tools/shoot-devin-019.mjs` with `PLINTH_SHOTS` set to a fresh output directory. Repeat with a separate directory and `--dark` for English. Run the two captures sequentially with ports 19312 and 19313 free.

For the additional surfaces, run `node tools/proof-preferences-019.mjs` in the desktop crate with the same mock build and scratch environment. The proof uses loopback ports 19316 and 19317, sets the locale and theme, visits all six groups with Enter, checks the notices and update-source controls, and captures both window sizes.
