# Motion coverage for 0.1.10

## Design brief

> 运动应该自然流畅，像现实世界中的事物一样运动。任何事物都不应该瞬间启动或停止。元素和运动都具有动量，加速或减速都需要时间。它们会受到重力等力的作用，沿着曲线而非直线运动。

In the desktop app, motion.js samples a smooth path with a controllable bend. Screen changes pass the measured position and an estimate of the last velocity to the replacement panel. The extra impulse is reserved for a small object landing. CSS transitions handle repeated changes to a persistent control. Durations below are the standard theme values.

| Surface | Implemented behavior | Verification |
| --- | --- | --- |
| Navigation, tabs, theme | Atomic swaps, 330 ms panel arc over 14 px, 200 ms tab shift over 4 px, local color transitions. A second navigation inherits the current movement. | Fast reversals, trusted input at swap, retained tab focus, screenshots and frame sampling |
| Buttons and selectors | 160 ms hover, 90 ms press to 97%, 200 ms release. Shared rail and segmented selection curves. | Keyboard, switch and segmented control checks |
| Dialogs and disclosure | Visible dialog entrance with a soft landing. Close from the current transform with the existing timeout and focus restoration. Native details keeps its 240 ms grid collapse. | Term dialog, Escape, FAQ and preferences |
| Lists | Model and engine lists plus download history use keyed FLIP. New rows fade, survivors move into vacated space over 240 or 420 ms. No duplicate removed controls. Unchanged transfer IDs bypass FLIP. | Engine reorder, progress samples and retained row focus |
| Feedback | Toast arc, transform-only download meter, existing value tweens and one-time chart reveal. | Monitor updates, streaming chat during composition, transfer progress |
| Tutorial | A completed row releases the icon into a 420 ms short arc after a 160 ms fade. The rail connects in place and the check holds for 640 ms before a 420 ms expansion. Pointer or focus reveals the real action immediately. | Completion, cancellation, resume, back, rapid steps, replay, reduced motion |
| Web admin | Local CSS press and switch feedback with reduced-motion override. | Narrow standalone stylesheet check |

## Regression checks

Run from the repository root with Node and the desktop test prerequisites.

- `node --test crates/plinth-desktop/tools/test-*.mjs`
- `node scripts/check-motion.mjs`
- `node crates/plinth-desktop/tools/check-panel-frames.mjs tmp/panel-frames` with playwright-core, pngjs and Edge.
- Build the custom-protocol mock-backend desktop and run `node crates/plinth-desktop/tools/check-shell-motion.mjs tmp/shell-motion` using a throwaway profile. The first direction check now waits for the preceding movement to finish at 0.12x. An interrupted slide intentionally starts at its current offset.

## Limits

- OS tray menus and native select popups follow Windows. The application controls their triggers. No custom menu replaces them.
- The LAN chat page lives on a separate change. Its local stylesheet can adopt the same press and release timings without importing the desktop module. History redraws and token updates must remain still.
- A list that becomes empty switches directly to its empty state. No previous row is retained. A superseded tutorial flight settles the earned node immediately. Only the screen transition carries velocity across changes.
- Motion checks use simulated service responses. They do not benchmark GPU inference, network transfers, or other operating systems.
