---
version: alpha
name: Basalt Period
description: "A calm, near-colourless iOS style: cool fog-grey paper, pure-white pebble cards with 28pt corners and no shadow, heavy lowercase headings that always end in a full stop, and one tall basalt slab — a black-to-charcoal monolith with a flat two-tone emblem, a centred white prompt and a single white capsule — as the one dark object on the home screen. Colour shows up only as tiny pastel arch badges."
colors:
  primary: "#1C1D1E"
  on-primary: "#FFFFFF"
  light:
    paper: "#EEEFEF"
    pebble: "#FFFFFF"
    chip: "#EDEEEE"
    hairline: "#E2E3E3"
    outline: "#D6D8D8"
    ink: "#161718"
    text: "#3A3C3E"
    secondary: "#7C7F81"
    tertiary: "#B4B7B8"
    basalt-top: "#030303"
    basalt-mid: "#161718"
    basalt-low: "#3A3B3C"
    emblem-grey: "#58595A"
  dark:
    paper: "#111213"
    pebble: "#1C1D1F"
    chip: "#27292B"
    hairline: "#2A2C2E"
    outline: "#36383A"
    ink: "#F2F3F3"
    text: "#D3D5D6"
    secondary: "#8F9294"
    tertiary: "#5E6163"
    basalt-top: "#000000"
    basalt-mid: "#0B0C0D"
    basalt-low: "#2A2B2C"
    emblem-grey: "#4A4B4C"
  badges:
    lavender: "#B49BE6"
    lavender-tag: "#8E9FD6"
    sand: "#E8DAC2"
    sage: "#BDD0C2"
    sage-tag: "#9DB8A5"
    mist: "#CAD6E2"
    mist-tag: "#A9BBCD"
typography:
  display-title: { fontFamily: SF Pro, fontSize: 46px, fontWeight: 700, lineHeight: 1.0, letterSpacing: -1.4px }
  slab-headline: { fontFamily: SF Pro, fontSize: 32px, fontWeight: 700, lineHeight: 1.15, letterSpacing: -0.6px }
  prompt-serif: { fontFamily: New York, fontSize: 30px, fontWeight: 600, lineHeight: 1.15 }
  greeting: { fontFamily: SF Pro, fontSize: 25px, fontWeight: 700, lineHeight: 1.1, letterSpacing: -0.6px }
  section-head: { fontFamily: SF Pro, fontSize: 21px, fontWeight: 700, lineHeight: 1.2 }
  card-title: { fontFamily: SF Pro, fontSize: 19px, fontWeight: 700, lineHeight: 1.2, letterSpacing: -0.3px }
  item-title: { fontFamily: SF Pro, fontSize: 17px, fontWeight: 600, lineHeight: 1.25 }
  button: { fontFamily: SF Pro, fontSize: 17px, fontWeight: 600, lineHeight: 1.0 }
  body: { fontFamily: SF Pro, fontSize: 15px, fontWeight: 400, lineHeight: 1.4 }
  meta: { fontFamily: SF Pro, fontSize: 13.5px, fontWeight: 400, lineHeight: 1.3 }
  eyebrow: { fontFamily: SF Pro, fontSize: 12.5px, fontWeight: 600, lineHeight: 1.2, letterSpacing: 3.6px }
  badge: { fontFamily: SF Pro, fontSize: 11px, fontWeight: 700, lineHeight: 1.0, letterSpacing: 3px }
  tab-label: { fontFamily: SF Pro, fontSize: 12px, fontWeight: 400, lineHeight: 1.0 }
rounded:
  tile: 3px
  day-box: 18px
  row: 22px
  panel: 26px
  card: 28px
  slab: 34px
  full: 9999px
spacing:
  page-margin: 16px
  card-gap: 12px
  card-padding: 20px
  row-height: 70px
  section-gap: 26px
  tab-bar: 58px
  fab: 60px
---

# Design System: Basalt Period (iOS)

All dimensions are iOS points (written as `px` in the front matter; 1px = 1pt). Reference device: iPhone 17 Pro, 402 × 874pt. The example product is **Kiln & Clay**, a home pottery studio log — the screens and copy are illustrations; the treatment travels to any calm, reflective, journal-like product.

## 1. Visual Theme & Atmosphere

Basalt Period is cool paper with smooth white stones on it, and one dark stone. The page is a flat fog grey (`#EEEFEF`) everywhere — behind the status bar, behind the tab bar, to the home indicator. On it sit **pebbles**: pure-white cards and capsules with generous continuous corners (22–28pt), no shadow, at most a 1pt hairline. Because white sits on very-light grey, the contrast is gentle: content reads as *placed*, not *raised*.

The voice is set by type. Page titles are **heavy lowercase geometric sans, tracked tight and always closed with a full stop**: `good evening.`, `pieces.`, `trends.`, `log.`. The full stop is the brand — it makes every screen sound like a calm, finished sentence. Everything else is sentence case or Title Case, mid-grey, and roomy.

The signature object is the **basalt slab**: on the home screen, one tall card (≈ 400pt) painted with a black-to-charcoal diagonal gradient (`#030303` top-right → `#3A3B3C` bottom-left). Inside it, centred: a flat two-tone emblem (white + `#58595A` grey, with one black detail line), a small grey eyebrow, a bold white two-line headline ending in a period, and one white capsule button. It is the only dark mass on the page and it carries the day's one task.

Secondary rhythms: **half-black / half-white editorial cards** (a black illustration panel on the left, a white text panel with a black capsule CTA on the right); **misty full-bleed photo pages** with one centred serif question in white; a row of **five white circle faces** drawn in thin black line for quick check-ins; and a **floating white week pill** with chevrons over the bottom of stats screens.

Colour is almost absent. The only hues are tiny **pastel arch badges** (lavender, sand, sage, mist) on content cards — each a rounded-top arch with a tracked-out uppercase tag capsule overlapping its foot.

**Key Characteristics:**
- Fog-grey paper `#EEEFEF` edge to edge; white pebbles on top; no drop shadows on cards
- Lowercase display titles that end in a period (`trends.`) — 46pt bold, −1.4pt tracking
- One basalt slab per home screen: diagonal black→charcoal gradient, 34pt corners, centred white content, white capsule CTA
- Weekday strip of pale numerals; today boxed in a 1.5pt outlined rounded square
- Half-black / half-white editorial cards with a black capsule CTA
- Pastel arch badges with tracked UPPERCASE tag capsules — the only colour
- Thin-line SF Symbols (light weight) in the 5-tab bar; active tab switches to the filled glyph in ink
- Black circular `+` FAB, 60pt, bottom-right above the tab bar
- Full-bleed misty photo pages with a centred serif question and a bare white action row

## 2. Color Palette & Roles

### Primary
- **Basalt** (`#1C1D1E`): FAB fill, black capsule CTAs, selected states, active chart bar, emblem detail lines. Not a background for screens — only for objects.
- **On Basalt** (`#FFFFFF`): text and glyphs on basalt.

### Canvas & Surfaces (Light)
- **Fog Paper** (`#EEEFEF`): the only screen background, including tab bar.
- **Pebble** (`#FFFFFF`): cards, rows, capsules, mood faces, the floating week pill.
- **Chip** (`#EDEEEE`): small neutral fills inside pebbles — `…` circles, stage capsules, neutral badge tags.
- **Hairline** (`#E2E3E3`): 1pt edge on white rows when they need separation.
- **Outline** (`#D6D8D8`): 1–1.5pt stroke for outline-only containers — the today box, the check-in panel, pill buttons on paper, section rules.

### Canvas & Surfaces (Dark)
- **Night Paper** (`#111213`), **Night Pebble** (`#1C1D1F`), **Night Chip** (`#27292B`), **Night Hairline** (`#2A2C2E`), **Night Outline** (`#36383A`).
- In dark mode the slab keeps its gradient (`#000000` → `#2A2B2C`) and gains a 1pt `#2A2C2E` edge so it separates from the night paper.
- Basalt CTAs invert to `#F2F3F3` fill with `#161718` text.

### Basalt Slab Gradient
- Linear, top-trailing → bottom-leading: `#030303` → `#161718` → `#3A3B3C`.
- Emblem grey `#58595A`; emblem white `#FFFFFF`; detail line Basalt.

### Text
- **Ink** (`#161718` / dark `#F2F3F3`): display titles, section heads, card titles, values.
- **Text** (`#3A3C3E` / dark `#D3D5D6`): legend labels, stage chips, row body.
- **Secondary** (`#7C7F81` / dark `#8F9294`): subtitles, card body, eyebrows, inactive tab items.
- **Tertiary** (`#B4B7B8` / dark `#5E6163`): dates in cards, card footnotes, inactive weekday numerals (`#C4C6C7`).

### Pastel Badges (content colour only)
| Badge | Arch fill | Tag capsule | Tag text |
|-------|-----------|-------------|----------|
| NEW | Lavender `#B49BE6` | `#8E9FD6` | White |
| FEATURED / BISQUE | Basalt `#1C1D1E` | Chip `#EDEEEE` | Ink |
| GLAZED | Sage `#BDD0C2` | `#9DB8A5` | White |
| DRYING | Mist `#CAD6E2` | `#A9BBCD` | White |
| (sand variant) | Sand `#E8DAC2` | `#D4C2A4` | White |

Badges never grow beyond ~70pt wide, never appear in chrome, never tint text.

### Semantic
- Success, warning and error are expressed in words and filled vs outline glyphs — no green/red UI. If a destructive confirm is unavoidable, use Basalt fill with white text and say exactly what will be lost.

## 3. Typography Rules

### Font Family
- **UI**: SF Pro (`.system`, default design). Bold 700 for display, Semibold 600 for buttons and item titles, Regular 400 for body. A geometric grotesk (e.g. a licensed Circular-style face) may replace it if available; keep the same weights.
- **Prompt serif**: New York (`.system(design: .serif)`) Semibold — used only for the single question on photo pages.
- **Digits**: `.monospacedDigit()` for dates, counts and legend values.

### Hierarchy

| Role | Size | Weight | Colour | Tracking | Notes |
|------|------|--------|--------|----------|-------|
| Display Title | 46pt | 700 | Ink | −1.4pt | Lowercase + period: `pieces.` Left on list screens, centred on stats |
| Slab Headline | 32pt | 700 | White | −0.6pt | Two centred lines, ends in a period |
| Prompt Serif | 30pt | 600 serif | White | 0 | Centred question on photo page |
| Greeting | 25pt | 700 | Ink | −0.6pt | Centred in the home top bar: `good evening.` |
| Section Head | 21pt | 700 | Ink | 0 | Title Case: `Your Pieces`; ruled underneath |
| Card Title | 19pt | 700 | Ink | −0.3pt | Inside white cards and panels |
| Item Title | 16.5–17pt | 600 | Ink | 0 | Piece names, row titles |
| Button | 16–17pt | 600 | Ink on white / White on basalt | 0 | Capsules only |
| Body | 14.5–15pt | 400 | Secondary | 0 | +2pt line spacing |
| Slab Eyebrow | 16pt | 400 | White 55% | 0 | Sentence case: `Tonight's Firing` |
| Tracked Eyebrow | 12.5pt | 600 | Secondary | +3.6pt | UPPERCASE: `STUDIO INSIGHTS` |
| Badge Tag | 11pt | 700 | per badge | +3pt | UPPERCASE in a 22pt capsule |
| Meta | 13–13.5pt | 400 | Tertiary | 0 | Dates, footnotes |
| Tab Label | 12pt | 400 / 600 active | Secondary / Ink | 0 | |

### Principles
- **The period is mandatory on display titles and slab headlines**; never on section heads, buttons or tab labels.
- Display titles are lowercase; everything else Title or sentence case; UPPERCASE only for tracked eyebrows and badge tags.
- Hierarchy is weight + size, not colour. Text is never tinted with a badge colour.
- Centre-aligned content lives inside the slab, the mood panel, the 2-column cards and the photo page; lists and editorial text are left-aligned.

## 4. Component Stylings

### Buttons
**White Capsule (on dark)** — 140 × 50pt, fill `#F6F6F6`, label 17pt 600 Ink. Used once, inside the slab.
**Basalt Capsule (on white)** — 46pt tall, 20pt horizontal padding, Basalt fill, white 16pt 600 label + 13pt `chevron.right`. Right-aligned at the foot of an editorial card.
**Pebble Pill (on paper)** — 42–44pt tall, white fill, 1pt Outline stroke, Ink label/glyph: search, `Weeks ⌄`.
**Outline Pill** — no fill, 1.5pt Outline stroke, Text content: streak counter `🔥 6`.
**FAB** — 60pt Basalt circle, white `plus` light 26pt, soft shadow `black 12%, r10, y4` (the only shadowed control besides the week pill).
**Dark Glass Chip (on photos)** — 46pt, `#2E3133` at 88%: `For You` capsule and round tool chips.

### Basalt Slab
- Full content width (page margin 16pt), ≈ 400pt tall, 34pt continuous corners, diagonal gradient (see palette), shadow `black 10%, r14, y6`.
- Stack (centred): emblem 150 × 140 (46pt top inset) → 34pt → eyebrow → 8pt → headline → 12pt → optional meta row (12.5pt, white 50%, SF Symbols) → 22pt → white capsule → 34pt bottom.
- Under the slab, 14pt below: one centred social-proof line, 14.5pt 500 Secondary (`412 potters fired a kiln today`).

### Flat Two-Tone Emblem
- A tall grey capsule (`#58595A`, 60 × 124, r30) with a white figure overlapping its left edge and a small white form nested inside the capsule; one 3pt Basalt line and one 6pt Basalt dot give it a face/mark. No gradients, no outlines.

### Weekday Strip
- Seven equal slots, 50 × 72pt cells: weekday 14pt, numeral 20pt, tabular; past/future days `#C4C6C7`.
- Today: Ink, semibold/bold, boxed by a 1.5pt Outline rounded square (r18), no fill.
- Optional 4pt Tertiary dot under days that hold an entry.

### Pebble Row
- 70pt tall, white, r22, 1pt Hairline; 14pt padding; 46pt pastel circle thumbnail with a small basalt glyph; title 16.5pt 600 Ink over meta 14pt Secondary; trailing Chip capsule (28pt) with a 13pt 600 stage word. 10pt between rows.

### Section Head (ruled)
- 21pt 700 Ink + trailing 18pt line glyph (`slider.horizontal.3`), 4pt inset; 1pt Outline rule 10pt below spanning the content width.

### Editorial Split Card
- 262pt tall, r28, clipped. Left 128pt: pure black panel with white flat illustrations (filled circles, starbursts of round-capped rays, outlined tile grids). Right: white panel, 16pt padding — date 13.5pt Tertiary → title 19pt 700 → body 14.5pt Secondary (max 4 lines) → Basalt capsule bottom-right.

### Arch Badge Card (2-column)
- White, r28, 236pt tall, no stroke; `…` chip (30pt circle, Chip fill) at top-right with 10pt inset.
- Arch 70 × 74 (semicircle top) in a pastel, white glyph inside; a tag capsule overlaps the arch foot. Then clay/category 13pt Secondary, name 17pt 600 Ink centred, note 13pt Tertiary centred (2 lines).

### Check-in Panel
- Outline-only container (no fill), r26, 1pt Outline. Title 19pt 700 centred, one 14.5pt Secondary line, five 56pt white circles with thin-line faces (1.6pt Ink strokes, 4pt dot eyes). Selected face: 1.5pt Ink ring.

### Ring Chart Card
- White card r28, padding 20. Title + subtitle left, bare `ellipsis` right. Ring 118pt, 11pt stroke, butt caps, small gaps between segments; segments in greys only (Basalt → `#6A6C6E` → `#A6A8AA` → `#D5D7D8`); total figure 30pt 700 centred with a 13pt unit. Legend: 9pt dots, 15.5pt 600 labels, tabular values right-aligned.

### Bar Card
- 14pt-wide capsule bars, rest `#C9CBCC`, empty `#E2E3E3` 6pt stub, current day Basalt; single-letter labels 12pt Tertiary (current bold Ink). No axes, no gridlines.

### Floating Week Pill
- 320 × 64pt white capsule, shadow `black 8%, r16, y4`, 10pt above the tab bar. Chevrons 17pt Secondary at each end; centred date range 13pt Secondary over `This week` 21pt 700 Ink.

### Photo Prompt Page
- Full-bleed misty photograph (cool grey haze over deep green-grey), top white fog wash, bottom 28% black wash for legibility.
- Top-left: `For You` dark-glass capsule + two round chips; optional counter at right (`3 of 12`).
- Centre: `lightbulb.fill` 26pt white → 14pt → serif question 30pt → 12pt → sans note 17pt white 92% → 18pt → white-16% metadata capsules.
- Bottom row, 34pt side padding: outline heart (left), `Write it out` 20pt 600 (centre), share glyph (right) — all white, no backgrounds.

### Navigation — Tab Bar
- Five equal slots on the paper, no fill change, no top rule. Glyph 21pt **light** outline SF Symbol, label 12pt below.
- Active: filled glyph variant + label 600, both Ink. Inactive: outline glyph + 400 label in Secondary at 85%.
- Order for the example: Studio · Prompts · Pieces · Log · Trends.

### Top Bars
- Home: outline streak pill (left) · centred greeting · 40pt basalt avatar circle with lowercase initials (right).
- List/stats: a single pebble pill at top-right (search or range picker); the display title sits below it, never inside a bar.

## 5. Layout Principles

### Spacing System
- Base 2pt; steps 4, 8, 10, 12, 14, 16, 18, 20, 22, 26, 34.
- Page margin 16pt; card gap 12pt; card padding 20pt; row gap 10pt; section gap 26pt.

### Screen Archetypes
- **Home**: top bar → week strip (10) → basalt slab (16) → proof line (14) → ruled section + pebble rows (26) → FAB.
- **Collection**: search pill → display title (6) → editorial split card (16) → section head (22) → 2-col arch cards (12).
- **Trends**: range pill → centred display title (8) → summary line (4) → check-in panel (22) → tracked eyebrow (28) → ring card (14) → bar card (12) → floating week pill.
- **Prompt**: full-bleed photo with centred serif question and bottom action row; tab bar stays on paper below it.

### Border Radius Scale
3 (tiles) · 18 (today box) · 22 (rows) · 26 (outline panel) · 28 (cards) · 34 (slab) · full (pills, chips, FAB, faces).

### Whitespace Philosophy
Large empty paper above display titles and around the slab is intentional; it gives the single dark object room to breathe. Never fill the paper with a second dark card.

## 6. Depth & Elevation
- Cards and rows: flat (no shadow). Separation by white-on-fog and occasional 1pt hairline.
- Slab: soft shadow `black 10%, r14, y6`.
- Floating controls (FAB, week pill): `black 8–12%, r10–16, y4`.
- Photo pages: depth comes from the image's haze, not from UI shadows.

### Motion
- Tab switches crossfade 0.2s. Mood face selection: ring fades in 0.15s with a 0.96→1 scale. Slab button press: opacity 0.7. Week pill chevrons slide content horizontally with a spring (response 0.35, damping 0.85).

## 7. Do's and Don'ts

### Do
- End lowercase display titles and slab headlines with a period
- Keep exactly one basalt slab on the home screen
- Use white pebbles with 22–28pt continuous corners on the fog paper
- Draw emblems and illustrations flat in black, white and one grey
- Limit colour to small pastel arch badges inside cards
- Use filled glyph variants only for the active tab

### Don't
- Don't add coloured header bars, gradients on paper, or tinted cards
- Don't drop-shadow ordinary cards
- Don't use purple or neon accents; lavender exists only as a 70pt badge
- Don't put two dark objects (slab + dark card) on one screen, except the half-black editorial panel on collection screens
- Don't use the serif outside photo prompt pages
- Don't uppercase anything except tracked eyebrows and badge tags

## 8. Responsive Behavior

### Device Sizes
- 375pt: display titles 40pt, slab ≈ 360pt, emblem scaled 0.85, 2-col cards keep 12pt gap.
- 402–440pt: values as specified.
- iPad: max content width 560pt centred; 3-column arch cards.

### Dynamic Type
Body, meta and item titles scale; display titles cap at +2 steps; slab headline wraps to 3 lines before shrinking.

### Touch Targets
Minimum 44pt; faces 56pt; FAB 60pt; tab slots full width ÷ 5.

### Safe Area Handling
Paper ignores all safe areas. Photo pages extend under the status bar; the tab bar sits on paper above the home indicator.

## 9. Agent Prompt Guide

### Quick Color Reference
- Paper `#EEEFEF` · Pebble `#FFFFFF` · Chip `#EDEEEE` · Outline `#D6D8D8` · Hairline `#E2E3E3`
- Ink `#161718` · Text `#3A3C3E` · Secondary `#7C7F81` · Tertiary `#B4B7B8`
- Basalt `#1C1D1E` · Slab gradient `#030303 → #161718 → #3A3B3C`
- Badges: Lavender `#B49BE6` · Sand `#E8DAC2` · Sage `#BDD0C2` · Mist `#CAD6E2`

### Example Component Prompts
- "Home: fog-grey paper, outline streak pill, centred `good evening.` 25pt bold, basalt avatar. Week strip with today boxed. A 34pt-radius basalt slab with a flat two-tone vase emblem, eyebrow `Tonight's Firing`, headline `Unload kiln at 21:40.`, white `Open log` capsule."
- "Collection: `pieces.` 46pt bold lowercase; half-black/half-white editorial card with black capsule CTA; 2-column white cards with pastel arch badges and tracked UPPERCASE tag capsules."
- "Trends: centred `trends.`; outline panel with five thin-line circle faces; tracked `STUDIO INSIGHTS`; white card with grey-only ring chart; floating white week pill with chevrons."
- "Prompt: full-bleed misty photo, `For You` dark-glass capsule, centred serif question in white, bottom row heart · `Write it out` · share."

### Iteration Guide
1. Start from paper + white pebbles; check nothing has a shadow except slab, FAB, week pill.
2. Check every display title is lowercase with a period.
3. Count dark objects: one slab (home) or one black editorial panel (collection).
4. Count hues: only pastel badges; remove any other colour.
5. Tighten tracking on titles (−0.6 to −1.4pt) until they feel heavy and compact.
