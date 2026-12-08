# Motion audit — Plinth desktop app and website

Scope: the desktop UI (`crates/plinth-desktop/ui`: `index.html`, `css/desktop.css`, the staged `vendor/mockup.css` from
`design/mockups/app.css`, `vendor/tokens.css` from `design/tokens/tokens.json`, `js/*.js`, `js/screens/*.js`) and the static
site (`site/index.html`, `styles.css`, `app.js`). Both themes (light, dark), one window size (1280×800) and the reduced-motion
path. No Rust behaviour is touched.

Method: read every stylesheet and every screen module; drove the built app (throw-away profile) and the site with Playwright,
animation playback slowed to 0.1× through CDP `Animation.setPlaybackRate`, frame strips collected by `tools/proof-motion.mjs`
(desktop) and the same helper for the site. Durations below are the shipped values, not the slowed playback.

The owner's rule decides every case: motion is natural and smooth, like things in the real world; nothing starts or stops
instantly; elements have momentum, speeding up and slowing down take time; they are affected by forces such as gravity and
travel along curves, not straight lines. Where `design-director` guidance says "no entrance, change immediately" for a very
frequent surface (keyboard-invoked controls, hover), the owner's rule wins: those stay very short (90–160 ms) but are still
eased.

## What the audit found before this change

| Severity | Element | Observed | Why it matters | Fixed by |
|---|---|---|---|---|
| Major | Screen switch (rail, tabs) | `[hidden]` toggled: the outgoing view is cut, the incoming view appears at once (`.view`'s `view-in` ran once at boot, not per navigation) | No continuity: the user cannot tell where the new page came from, and the switch is a hard cut | directional view entrance from the rail order |
| Major | Rail selection | Border/weight change only; the active icon replays a `pop` keyframe on each navigation | No spatial relationship between old and new selection; a keyframe restarts instead of retargeting | a single indicator that glides between items (FLIP) |
| Major | Chat streaming | `update()` replaces the last `.msg` with `outerHTML`, and `.msg` carries `animation: view-in`: the whole bubble re-enters **on every streamed chunk** | Re-entrance at ~10 Hz: the message jitters while being read | entrance only for genuinely new messages (`enterOnce`), streaming patch is quiet |
| Major | MTP update notice progress | `transition: width .2s linear` (layout property) | Jank on every progress tick; `MOTION-002` | the shared `.bar` with `scaleX` |
| Major | `.meter` | `transition: flex …` (layout property) | Jank; `MOTION-002` | pointer-coupled flex (no transition), documented |
| Major | Checks | `scale(0)` on the tick | `MOTION-003` | grows from 0.6 with a spring |
| Major | Dragging the status pill / any `:active` | Press feedback reached 0.97 by a linear-ish curve and snapped back with no momentum | A pressed control that releases dead feels broken | quick press-down, spring release |
| Major | Toasts | Enter is a spring fade-up; exit is an opacity cut with no travel | A toast drops in but vanishes instantly (a listed common failure) | enter decelerates, exit accelerates downward under gravity |
| Major | Dialogs | Enter animates; close is an instant `display: none` (Esc and backdrop too) | Exit not on the same path; the surface blinks out | exit on the entry path, shorter; backdrop fades |
| Minor | List rebuilds | `.mcard`, `.row`, `.err-block`, `.notice.caution`, `.test-result` replay a 200 ms `view-in` on every re-render (every notify) | Motion on a repeated surface: a filter change makes the whole list flicker | entrance once per new element; FLIP for reorder |
| Minor | Progress bars | `scaleX` transition exists (good) but 350 ms with a generic curve, and rebuilt bars restart from zero | Slight lag and a visible re-fill | retarget in `--motion-medium` with ease-out, keep the element between updates |
| Minor | Monitor numbers and charts | Values are `textContent` swaps; sparkline paths are rewritten per sample | A live reading jumps; the chart snaps between frames | values tween monotonically (no overshoot), path eases between the last two frames |
| Minor | Segmented controls | Checked pill appears with a `pop` keyframe; no glide | No momentum between options; keyframe restarts | one pill that glides between labels (spring, clamped) |
| Minor | Model state badge | `setHtml` swaps the pill (colour + word) instantly | A state change is the one thing that should cross-fade | short crossfade of the badge; colour transitions stay |
| Minor | Accordion chevron | Rotates 180° with the panel's curve | Reads as a separate object from the panel | spring, travels with the panel |
| Minor | Details (`<details>`, `.how`, `.model-set`) | Native instant open | Hard cut on a visible state change | content fades in on open (opacity only) |
| Minor | Hero (site) | No entrance: the slab and the copy are simply there | The one authored page-load moment is unused | lead slab, then copy, then CTAs, short stagger |
| Minor | Section reveal (site) | Fade + 14 px rise, 360 ms, once | Works; slightly long for a scroll reveal and `ease-standard` is an ease-out | 320 ms, ease-out, one lead per section |
| Enhancement | Card hover (app and site) | Colour/border only | No weight to the surface under the pointer | 2 px lift on fine pointers |
| Enhancement | Website CTA | 140 ms background change | Press has no feedback | press scale, spring release |

## Token set (design/tokens/tokens.json → vendor/tokens.css; the site declares the same values)

Durations: `--motion-instant` 90 ms (press, release), `--motion-fast` 120 ms, `--motion-short` 160 ms, `--motion-select`
150 ms, `--motion-base` 200 ms, `--motion-medium` 240 ms, `--motion-slow` 350 ms, `--motion-long` 420 ms, `--motion-draw`
500 ms (line draw), `--motion-expressive` 640 ms (first run, hero), `--motion-shake` 360 ms, `--motion-pulse` 700 ms.

Easings: `--motion-ease-enter` `cubic-bezier(.23,1,.32,1)` (decelerate, entrances), `--motion-ease-exit`
`cubic-bezier(.55,0,.85,.36)` (accelerate, exits), `--motion-ease-move` `cubic-bezier(.77,0,.175,1)` (on-screen movement),
`--motion-ease-drawer` `cubic-bezier(.32,.72,0,1)`, `--motion-ease-standard` (legacy default, kept), `--motion-spring-soft`
`linear(...)` (≈4 % overshoot, knobs, press release), `--motion-spring-weight` `linear(...)` (≈8 % overshoot,
toasts, sheets), `--motion-spring-selection` `linear(...)` (≈0.5 % overshoot: a rail or segmented indicator glides with
momentum but never lands on the wrong item), `--motion-ease-linear`.

Distances: `--motion-shift-xs` 2 px, `--motion-shift-sm` 4 px, `--motion-shift-md` 8 px, `--motion-shift-lg` 14 px,
`--motion-shift-xl` 24 px, `--motion-lift` 2 px, `--motion-press-scale` .97, `--motion-select-scale` .96,
`--motion-scale-in` .98.

Stagger: `--motion-stagger-tight` 40 ms, `--motion-stagger` 60 ms, `--motion-stagger-loose` 90 ms, cap
`--motion-choreo-cap` 480 ms.

Reduced motion (`prefers-reduced-motion: reduce`): every distance, lift and scale collapses to zero, the two springs and the
drawer curve become the plain ease-out, and only opacity and colour change remain. Nothing is motion-only: every status keeps
its word, icon and colour.

## Surfaces

### Shell and navigation

| Surface | Trigger | Frequency | Purpose | Current motion | Planned motion | Reduced motion |
|---|---|---|---|---|---|---|
| Rail → view | click a rail item, or a hash change | many times a session | continuity | hard cut; active icon `pop` 150 ms | incoming view enters from the side of travel: `opacity` 0→1 + `transform: translateX(±14 px)`, `--motion-base`, `--motion-ease-enter`, x only (a single axis cannot read as a straight diagonal); outgoing view is replaced in the same frame; 200 ms | crossfade only, 120 ms |
| Rail selection indicator | same | many | state + continuity | border/weight only | one `.rail-ind` behind the items: `transform: translate3d(0,y,0)` between item centres, `--motion-medium`, `--motion-spring-selection` (FLIP; retargets mid-flight), no travel on first paint | position snaps, the item border stays as the static cue |
| Rail item press | pointer down | many | feedback | scale .97 at once | press `--motion-instant` ease-exit to .97, release on `--motion-short` spring-soft | no scale, opacity only |
| Top-bar buttons (theme, refresh, status pill, update chip) | click | many | feedback | colour only; refresh icon spins | press/release as buttons; refresh icon spin stays 500 ms linear (a mechanical loop, under 5 s) | no scale, no spin (opacity breathe) |
| Theme switch | click | now and then | explanation + state | attribute swap, only `body` transitions colour | 180 ms root crossfade through `document.startViewTransition` when available; the glyph swaps inside the same frame | instant swap |
| Status pill live text | every sample while generating | many | state | text swap | text swaps in place (a live number does not animate); its `.dot` keeps a colour transition | same |
| Update chip appears | update state change | rare | attention | `hidden` toggles | drops in: `translateY(-6 px)`→0 with `--motion-ease-enter`, leave: falls out with `--motion-ease-exit`, 160 ms | crossfade |

### Screens (inside a view)

| Surface | Trigger | Frequency | Purpose | Current motion | Planned motion | Reduced motion |
|---|---|---|---|---|---|---|
| Page-level re-render (`el().innerHTML = …`) | notify (`instance`, `refresh`, `hub` …) | many | state | `.card`/`.mcard`/`.row` entrance replays | no entrance on rebuild; new elements rise once through `enterOnce` (`.enter`, `translateY(8 px)`+`opacity`, `--motion-short`, ease-enter) | new elements crossfade |
| Models list | search, tab, tier | now and then | continuity + state | full rebuild, cards replay | FLIP: surviving `.mcard` glide to their new slot (`translateY`, `--motion-base`, ease-move), new cards rise, removed cards are gone (a filter is a destination, not a journey); grid cells keep their size | no glide, crossfade |
| Model card hover | pointer over | repeatedly | feedback | border colour | `translateY(-2 px)` lift, `--motion-short` ease-enter, fine pointers only | none |
| Engine rows (workspace) | selection change | now and then | state | rebuild, border colour | selection border colour `--motion-select`; the row's thumb icon pops on the new selection (spring-soft, 160 ms) | colour only |
| Prepare steps (`.stage`) | task progress | now and then | state + attention | `step-in` keyframe, `shake` on failure | keep (spring settle 200 ms); a failed step shakes 360 ms then settles | no scale, colour + word |
| Save bar (parameters) | dirty / saved | now and then | state | the status badge swaps colour and word with a 200 ms colour transition | the badge changes colour and word over `--motion-base`; no entrance for a bar that is always in the flow | colour change only |
| Chat message | send / stream | many | attention + continuity | `view-in` on every chunk | new bubble rises once: `translateY(8 px)`+`opacity`, `--motion-short` ease-enter; streaming patches never animate; the caret breathes 700 ms | message appears, caret static |
| Logs | new line | many | attention | `view-in` per line | new lines fade + rise 2 px once (`--motion-fast`), older lines never move | fade only |
| Monitor KPI numbers | every sample (≤1 Hz) | many | state | text swap | tween from the previous value to the new one over `--motion-slow`, monotone ease-out, exact landing; unit suffix fixed | final value at once |
| Monitor sparkline | every sample | many | track (a live reading) | path rewritten | points ease from the previous frame to the new one over `--motion-base` ease-out, retargeting if a sample lands mid-tween; no overshoot | final path |
| Monitor bars/lines chart | new request | now and then | explanation | rebuilt | rebuilt chart fades in `--motion-fast` (opacity only: a chart is read, so it does not travel) | fade |
| Context bar | model state change | now and then | state | `scaleX` 350 ms | `scaleX` retarget `--motion-medium` ease-out | same |
| Model state badge (`#m-pill`, slab data-state) | state change (loading→running→stopped/error) | now and then | state | innerHTML swap | 160 ms crossfade of the badge (opacity + 2 px rise), colour transitions as before; the slab's emblem answers with the existing bump | crossfade |
| Engine download / convert / update progress | task events | now and then | state | `scaleX` 350 ms, rebuilt bars restart | `--motion-medium` ease-out; a screen that redraws its markup hands the new bar the previous fill (`applyVars`), so the fill retargets instead of restarting at zero | same |
| Toasts | any action | many | feedback | spring fade-up enter, opacity cut exit | enter from 12 px above, decelerating (lands); exit accelerates downward + fades (gravity), `--motion-short` out | fade only |
| Dialogs (`#dlg-*`) | open / close / Esc / backdrop | now and then | continuity | enter 200 ms, exit instant | enter `opacity` + `scale(.98) translateY(8 px)`, `--motion-medium` ease-enter; exit on the same path in `--motion-short` ease-exit; the backdrop fades with it | crossfade, 120 ms |
| Onboarding dialog | first run, resume | rare | explanation | full-screen dialog enters with `view-in`; the body re-enters on each step | dialog: `--motion-long` ease-drawer from below; the step body follows the travel direction (x, ±14 px, `--motion-base`); step dots' scale stays | crossfade of the step body |
| Accordions (`.acc`) | click | now and then | continuity | `grid-template-rows` 200 ms + chevron rotate | `grid-template-rows` `--motion-medium` ease-move (the one documented layout animation: it is the collapse primitive), chevron spring-soft; panel opacity trails the geometry | opens at once |
| `<details>` (how-was-this-decided, per-model settings) | click | now and then | continuity | native instant | content fades in 120 ms after open | instant |
| Buttons everywhere | press | many | feedback | scale .97, no release momentum | press `--motion-instant` to .97 with ease-exit, release on `--motion-short` spring-soft | opacity only |
| Switch (`.switch`) | click | many | feedback + state | knob 200 ms spring; colour 150 ms | knob 160 ms on `--motion-spring-soft` (overshoot ≤4 %), squashes 6 % while held, settles; track colour `--motion-select`; knob colour at the end of the crossing | knob jumps, colour transitions |
| Checkbox | click | now and then | feedback | tick grows from `scale(0)` | tick grows from `scale(.6)`+`opacity 0` with spring-soft, 160 ms; box colour 150 ms | tick appears |
| Segmented control (`.seg`) | click / arrow keys | many | state | checked pill appears with a `pop` keyframe | one `.seg-pill` glides to the chosen label: `translateX` + `scaleX`, `--motion-base`, spring-soft, clamped (a segmented control is not a value channel); labels' colour 150 ms | pill snaps |
| View tabs (`.view-tabs`) | click | many | state | background colour 150 ms | keep colour; add press; the selected tab's label stays put (no sliding underline: the strip wraps) | same |
| Model-state dots (`.dot`) | state | many | state | colour 200 ms | keep; busy states breathe (700 ms loop, pausable by reduced motion) | static half-filled dot |
| Progress bar (`.bar`) | value change | many | state | `scaleX` 350 ms | `scaleX` `--motion-medium` ease-out; indeterminate keeps a 700 ms breathe | same |

### Website (`site/`)

| Surface | Trigger | Frequency | Purpose | Current motion | Planned motion | Reduced motion |
|---|---|---|---|---|---|---|
| Hero | first paint | once | explanation | none | the slab is the lead: `opacity`+`translateY(16 px)`, `--motion-expressive` ease-enter; the copy follows at +60 ms, CTAs at +120 ms (`--motion-stagger`), then the API row; total under 900 ms | everything visible at once |
| Sections (`.reveal`) | scroll into view | once per section | attention | fade + 14 px, 360 ms, once | 320 ms ease-enter, 14 px, once, `IntersectionObserver` unobserves; nothing behind reading | instant |
| Section cards | scroll into view with the section | once | none | none | none (the section is the unit; cards do not stagger) | none |
| CTA / buttons | hover, press | many | feedback | colour 140 ms | hover colour + 2 px lift (fine pointers), press scale .97 `--motion-instant`, release spring | colour only |
| Gallery / engine / CLI panels | tab click | now and then | continuity | image crossfades 220 ms (`is-swapping`); panels swap text | keep the image crossfade (200 ms), add a 120 ms fade + 4 px rise on the panel content | crossfade |
| Toast | copy | now and then | feedback | fade + rise, spring 220 ms, exit by class removal | enter decelerating, exit accelerates downward + fades (`--motion-short`) | fade |
| Nav links, footer links | hover | many | feedback | colour 140 ms | keep | keep |

## Not verified

- The 4× CPU throttle check was done by eye on the built app (Chrome DevTools throttling is not reachable over the WebView2
  CDP session from this harness); the frame strips at 0.1× were the measurement.
- Safe-area and touch/drag gestures (`Pattern 05`, `13`, `14`) do not exist in this product: the desktop app has no drag-to-
  dismiss, swipe-to-delete or reorder handles, and the site has no carousel. Nothing to audit there.
- The installed release build was not launched (the owner's rule); every capture is a dev build with a throw-away profile.
