# First chat in Plinth 0.1.9

These images show the desktop WebView2 app with the demo backend and synthetic library, instance, running options and task events. Each link opens a full-size PNG. The baseline is eff2b7d9. Its default demo gateway port was occupied. The new captures use a separate loopback port. Gateway state and timestamps vary independently of the interface changes.

| Screen | Before | Chinese, light | English, dark |
| --- | --- | --- | --- |
| empty 1600x900 | [before](empty-1600x900-before.png) | [zh](empty-1600x900-zh.png) | [en](empty-1600x900-en.png) |
| selected 1600x900 | — | [zh](selected-1600x900-zh.png) | [en](selected-1600x900-en.png) |
| transfer 1600x900 | — | [zh](transfer-1600x900-zh.png) | [en](transfer-1600x900-en.png) |
| running 1600x900 | [before](running-1600x900-before.png) | [zh](running-1600x900-zh.png) | [en](running-1600x900-en.png) |
| error 1600x900 | — | [zh](error-1600x900-zh.png) | [en](error-1600x900-en.png) |
| models 1600x900 | [before](models-1600x900-before.png) | [zh](models-1600x900-zh.png) | [en](models-1600x900-en.png) |
| downloads-active 1600x900 | [before](downloads-active-1600x900-before.png) | [zh](downloads-active-1600x900-zh.png) | [en](downloads-active-1600x900-en.png) |
| failures 1600x900 | — | [zh](failures-1600x900-zh.png) | [en](failures-1600x900-en.png) |
| empty 860x900 | [before](empty-860x900-before.png) | [zh](empty-860x900-zh.png) | [en](empty-860x900-en.png) |
| selected 860x900 | — | [zh](selected-860x900-zh.png) | [en](selected-860x900-en.png) |
| transfer 860x900 | — | [zh](transfer-860x900-zh.png) | [en](transfer-860x900-en.png) |
| running 860x900 | [before](running-860x900-before.png) | [zh](running-860x900-zh.png) | [en](running-860x900-en.png) |
| error 860x900 | — | [zh](error-860x900-zh.png) | [en](error-860x900-en.png) |
| models 860x900 | [before](models-860x900-before.png) | [zh](models-860x900-zh.png) | [en](models-860x900-en.png) |
| downloads-active 860x900 | [before](downloads-active-860x900-before.png) | [zh](downloads-active-860x900-zh.png) | [en](downloads-active-860x900-en.png) |
| failures 860x900 | — | [zh](failures-860x900-zh.png) | [en](failures-860x900-en.png) |
| startup 860x900 | — | [zh](startup-860x900-zh.png) | [en](startup-860x900-en.png) |

## Checks

- Both Windows builds completed with the locked dependency set. Only the mock build ran. The production backend was compiled in the dev profile.
- All 271 Node tests passed. Both catalogs passed check-i18n. Each language passed 60 route checks.
- Each theme and locale pair passed the row and control fit audits at both widths with reduced motion. Enter opened discovery, downloads and chat from Studio. Launch parameters opened and returned. Stop was cancelled and task details were dismissed with Escape.
- A separate isolated mock session used the real controls without seeding the page. Discovery, prepare and start, a completed chat reply, confirmed stop and restart passed at 860×900.
- The text inset audit caught 40 metric and badge spacing violations on the pre-fix 1600×900 build. The updated controls passed at both widths in both languages.
- No real download, engine launch, inference, or live service interruption was tested. The parameter redesign is pending integration.

## Reproduction

From the desktop crate, build with `cargo build --locked --features "custom-protocol mock-backend"`. Point `PLINTH_PLAYWRIGHT_FROM` at a package.json beside a node_modules containing playwright-core and set `PLINTH_WORK` to a scratch folder. Run `node tools/shoot-devin-019.mjs` with `PLINTH_SHOTS` set to a fresh output directory. Repeat with a separate directory and `--dark` for English. Run the two captures sequentially with ports 19312 and 19313 free.
