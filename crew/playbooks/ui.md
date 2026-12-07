---
name: ui
title: Interfaces people can use: rule cards for the web
when: Any change people see or touch on the web: pages, components, forms, styles, motion, copy.
personas: design
---
# UI

Each card: what to do, then how to check it. `lint:` names a rule that can enforce it; prefer the linter
over memory when the project has it.

## Structure and accessibility (critical)
- **real-elements**: `button` for actions, `a href` for navigation, `label` for inputs, one `h1` and headings
  in order, native elements before ARIA. A clickable `div` is a bug. lint: jsx-a11y.
- **names**: every control has an accessible name; icon buttons get `aria-label`; decorative images and
  icons get `alt=""` / `aria-hidden`. Check the accessibility tree, not the pixels.
- **keyboard**: everything works by keyboard in a sensible order; no positive `tabindex`; skip link on
  pages with navigation; `lang` on `html`.
- **focus**: visible `:focus-visible` ring with 3:1 contrast, never removed without a replacement, never
  hidden under sticky headers (`scroll-margin-top`).
- **dialogs**: native `<dialog>` or the APG pattern: focus in on open, trapped, Escape closes, focus returns;
  the rest of the page `inert`.
- **color**: text contrast 4.5:1 (3:1 for large text, UI parts, field borders); meaning never by color alone;
  works in forced-colors mode.

## Forms (high)
- **labels**: visible labels; placeholders are examples, not labels.
- **input-types**: right `type`, `inputmode`, `autocomplete` and `name`; spellcheck off for codes, emails,
  usernames; never block paste; 16px+ inputs on mobile so iOS doesn't zoom.
- **errors**: validate after input, not by blocking keys; errors next to the field, tied with
  `aria-describedby` and `aria-invalid`; focus the first error; keep what the user typed.
- **submit**: Enter submits (Cmd/Ctrl+Enter in a textarea); button stays enabled until the request starts,
  then shows progress and blocks double submits; the server validates no matter what the client did.
- **leaving**: warn before discarding unsaved changes.

## States (high)
- **every-state**: each view designs loading, empty, partial, error and success; disabled is not shown by
  opacity alone.
- **no-jump**: placeholders keep the final size; images have dimensions or `aspect-ratio`; no layout shift
  after load (CLS < 0.1).
- **loaders**: wait ~150-300ms before showing a spinner, then keep it ~300ms+ so it doesn't flash.
- **optimistic**: optimistic updates roll back with a message on failure.
- **destructive**: confirm or offer undo.
- **announce**: toasts and async errors use a polite live region.
- **url-state**: filters, tabs, pagination and open panels live in the URL; back and forward restore them
  and the scroll position.

## Layout (medium)
- **widths**: works from 320px to ultra-wide and at 200% zoom with no sideways scroll; test 375, 768, 1024,
  1440; use `dvh`/`svh`, not `vh`, for full-height mobile layouts; respect safe-area insets.
- **targets**: 24px minimum, 44px on touch.
- **long-content**: long names, unbroken words, URLs, big numbers and empty values don't break layout
  (`min-width: 0` on flex children, wrap or truncate with the full text available).
- **numbers**: tabular figures for columns and changing numbers; right-aligned in tables.
- **spacing**: one spacing scale (4 or 8px base) from tokens; space above a heading at least twice the space
  below; nested radii: inner = outer minus the gap.

## Type and color (medium)
- **type**: sizes in `rem`; body 16px+; line length ~45-75 characters; body line-height ~1.5, headings
  ~1.2; at most 2-3 families and a few weights; `text-wrap: balance` on headings.
- **tokens**: colors from tokens, not literals; neutrals consistently warm or cool; dark theme sets
  `color-scheme: dark` and is checked, not inverted.

## Motion (medium)
- **reduced-motion**: honor `prefers-reduced-motion` (keep only opacity and color changes).
- **cheap-properties**: animate `transform` and `opacity`; never `transition: all`.
- **by-frequency**: no motion on actions used many times a day or opened from the keyboard; short (100-250ms)
  for controls; up to ~400ms for dialogs and drawers; exits faster than entrances; no ease-in on UI.
- **meaning**: animate only to show cause and effect or where something came from; interruptible; no
  autoplay longer than 5s without pause.

## Words (medium)
- **labels-say-what**: buttons name the action ("Save changes"); errors say what happened and what to do;
  every screen offers a next step.
- **locale**: dates, numbers, currency and plurals via `Intl`; `lang` and `dir` set; logical CSS properties
  (`margin-inline-start`) so right-to-left works; `translate="no"` on code and brand names.

## Looks generated (low, but users notice)
- Avoid the template look: purple-blue gradients and gradient text, three icon-title-blurb cards in a row,
  icons in colored circles, everything centered, emoji as icons, fake testimonials and round invented
  metrics, "Unlock the power" or "Welcome to" copy, Lorem/John Doe/Acme placeholders.

## Speed (medium)
- **inp**: interactions respond within ~200ms; long work off the main thread; inputs that trigger requests
  are debounced; lists over ~50 items virtualized.
- **media**: lazy-load below the fold, never the main (LCP) image; preload critical fonts; video instead of GIF.

## Check before done
- Open the page; tab through it; try 320px, 200% zoom, dark mode; trigger empty and error states.
- Run the project's accessibility checks (axe, Lighthouse, jsx-a11y) if it has them; no new console errors.
- Size 2+: give the diff and the screens to the design persona.

## Memory
- The product's own conventions (component library, spacing scale, tone) are rules: record them the first
  time the user corrects you.
