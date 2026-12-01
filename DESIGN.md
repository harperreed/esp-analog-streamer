---
name: Linecast
description: Board-served pages for an analog-to-network audio streamer, styled as broadcast studio door signage.
colors:
  green: "#1e4b3a"
  red: "#c3271d"
  amber: "#e5a01a"
  off: "#7b857f"
  on-plate: "#fbfbf6"
  wall: "#ecede6"
  panel: "#f8f8f3"
  ink: "#16201b"
  ink-2: "#47534d"
  rule: "#c6cabf"
  wall-dark: "#111714"
  panel-dark: "#19211d"
  ink-dark: "#e8ebe3"
  ink-2-dark: "#a7b1aa"
  rule-dark: "#2f3a34"
  green-dark: "#24604a"
  off-dark: "#6c7770"
  error-dark: "#ff8b7e"
typography:
  display:
    fontFamily: "Barlow Condensed, DIN Condensed, Sign Fallback, system-ui, sans-serif"
    fontSize: "clamp(3rem, 15vw, 8rem)"
    fontWeight: 700
    lineHeight: 0.9
    letterSpacing: "0.03em"
  headline:
    fontFamily: "Barlow Condensed, DIN Condensed, Sign Fallback, system-ui, sans-serif"
    fontSize: "clamp(1.6rem, 7vw, 2.5rem)"
    fontWeight: 600
    lineHeight: 1
  wordmark:
    fontFamily: "Barlow Condensed, DIN Condensed, Sign Fallback, system-ui, sans-serif"
    fontSize: "1.5rem"
    fontWeight: 700
    lineHeight: 1
    letterSpacing: "0.06em"
  title:
    fontFamily: "Barlow Condensed, DIN Condensed, Sign Fallback, system-ui, sans-serif"
    fontSize: "1.25rem"
    fontWeight: 700
    lineHeight: 1.1
    letterSpacing: "0.08em"
  label:
    fontFamily: "Barlow Condensed, DIN Condensed, Sign Fallback, system-ui, sans-serif"
    fontSize: "1.05rem"
    fontWeight: 600
    lineHeight: 1
    letterSpacing: "0.08em"
  stage:
    fontFamily: "Barlow Condensed, DIN Condensed, Sign Fallback, system-ui, sans-serif"
    fontSize: "0.95rem"
    fontWeight: 700
    lineHeight: 1
    letterSpacing: "0.1em"
  body:
    fontFamily: "system-ui, sans-serif"
    fontSize: "16px"
    fontWeight: 400
    lineHeight: 1.5
  note:
    fontFamily: "system-ui, sans-serif"
    fontSize: "0.9rem"
    fontWeight: 400
    lineHeight: 1.5
rounded:
  lamp: "2px"
  control: "4px"
  plate: "6px"
spacing:
  control-gap: "0.5rem"
  gutter: "1rem"
  section: "2.25rem"
  column-gap: "2.5rem"
  page-end: "3rem"
components:
  sign:
    backgroundColor: "{colors.green}"
    textColor: "{colors.on-plate}"
    typography: "{typography.display}"
    rounded: "{rounded.plate}"
    padding: "1.4rem 1.6rem 1.25rem"
  sign-live:
    backgroundColor: "{colors.red}"
    textColor: "{colors.on-plate}"
  sign-fault:
    backgroundColor: "{colors.amber}"
    textColor: "{colors.ink}"
  sign-small:
    backgroundColor: "{colors.green}"
    textColor: "{colors.on-plate}"
    rounded: "{rounded.plate}"
    padding: "1.2rem 1.6rem"
  path:
    backgroundColor: "{colors.panel}"
    textColor: "{colors.ink}"
    rounded: "{rounded.plate}"
    padding: "0.75rem 0.9rem 0.8rem"
  lamp:
    backgroundColor: "{colors.off}"
    rounded: "{rounded.lamp}"
    size: "0.7rem"
  lamp-ready:
    backgroundColor: "{colors.green}"
  lamp-live:
    backgroundColor: "{colors.red}"
  lamp-fault:
    backgroundColor: "{colors.amber}"
  button:
    backgroundColor: "{colors.panel}"
    textColor: "{colors.ink}"
    typography: "{typography.label}"
    rounded: "{rounded.control}"
    padding: "0.55rem 0.9rem"
    height: "2.75rem"
  button-hover:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.wall}"
  button-go:
    backgroundColor: "{colors.green}"
    textColor: "{colors.on-plate}"
    typography: "{typography.label}"
    rounded: "{rounded.control}"
    padding: "0.55rem 0.9rem"
    height: "2.75rem"
  button-go-hover:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.wall}"
  button-quiet:
    backgroundColor: "{colors.panel}"
    textColor: "{colors.ink}"
    rounded: "{rounded.control}"
    padding: "0.4rem 0.7rem"
    height: "2.4rem"
  select:
    backgroundColor: "{colors.panel}"
    textColor: "{colors.ink}"
    typography: "{typography.body}"
    rounded: "{rounded.control}"
    padding: "0.55rem 0.9rem"
    height: "2.75rem"
    width: "100%"
  bar:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.on-plate}"
  bar-link:
    textColor: "{colors.on-plate}"
    typography: "{typography.label}"
    padding: "1.1rem 0 0.85rem"
---

# Design System: Linecast

## Overview

**Creative North Star: "On Air"**

The pages are the door of a broadcast studio. One flat enamel plate hangs on a painted wall, and its colour answers the first question a visitor has: is sound getting through. Green stands by, red is on air, amber needs attention. Everything under the plate is plain: a strip that follows the signal from the jack to the speaker, then ordinary web controls and readable text.

The system is flat and quiet. It has no glow, no gradient and no drop shadow. Signs, headings, tabs and buttons speak in condensed capitals. Reading text uses the device's own face. Figures are tabular everywhere, because levels, counters and uptimes change in place.

The board serves these pages from its own flash, and the firmware image has little room left. The three pages share one stylesheet and one script, about 43 kB together and unminified. Every control is a standard web control: `button`, `select`, checkbox, `audio`, `dl`. The condensed face is the only asset from the internet. It loads without blocking, and the page must read correctly without it.

**Key Characteristics:**
- One sign plate per page carries the state. Its colour is the answer.
- Four state colours with fixed meanings: green, red, amber, grey.
- Flat surfaces. A thin inset line on the plate is the only ornament.
- Condensed capitals for signs and controls; the system face for reading.
- Standard controls, small files, no dependence on the network beyond the board.
- Light and dark walls share the same red and amber plates.

## Colors

A painted wall, dark ink, and three enamel plate colours whose meaning never changes.

### Primary
- **Plate Green** (#1e4b3a, dark wall #24604a): standing by, ready. The resting sign plate, the ready lamp, the one filled button, the checkbox accent and the text selection.

### Secondary
- **Plate Red** (#c3271d): on air, carrying audio. The live sign plate, the live lamp and the lit connector between stages. Error sentences also use it as text (#ff8b7e on the dark wall).

### Tertiary
- **Plate Amber** (#e5a01a): needs attention. The fault sign plate and the fault lamp. Text on it is ink, not white. It is also the focus ring on the dark wall.

### Neutral
- **Wall** (#ecede6, dark #111714): the page background.
- **Panel** (#f8f8f3, dark #19211d): the signal path strip, buttons and selects.
- **Ink** (#16201b, dark #e8ebe3): text and control borders. The top bar is ink in both themes.
- **Second Ink** (#47534d, dark #a7b1aa): notes, fact labels, stage notes.
- **Rule** (#c6cabf, dark #2f3a34): hairlines, the unlit connector, the cover-art placeholder.
- **Lamp Off** (#7b857f, dark #6c7770): a stage with no state yet.
- **Plate White** (#fbfbf6): text and the inset line on green and red plates, and on the bar.

### Named Rules
**The Fixed Meaning Rule.** Green means standing by or ready. Red means carrying audio. Amber means needs attention. Grey means off. A plate or lamp never uses these colours for anything else.

**The Word With The Colour Rule.** Every plate and every lamp carries a word that says the same thing as its colour. Colour never carries state alone.

**The Shared Plate Rule.** Red, amber and plate white are the same on both walls. Only the wall, panel, inks, rule, green and lamp-off change for dark.

## Typography

**Display Font:** Barlow Condensed 600 and 700 (with DIN Condensed, then "Sign Fallback": a local bold face from Arial Narrow, Roboto Condensed, Liberation Sans Narrow, Arial, Helvetica Neue, Roboto, Noto Sans or Liberation Sans at `size-adjust: 80%`, then system-ui)
**Body Font:** system-ui (with sans-serif)
**Label/Mono Font:** ui-monospace for inline code only

**Character:** Stencilled signage over plain reading text. The condensed capitals belong to things that are signs or controls; sentences stay in the device's face.

Barlow Condensed loads from Google Fonts through a stylesheet link that starts as `media="print"` and switches to `all` on load, with `display=swap`. The page draws at once with the fallback stack. On a network with no internet the fallback is the permanent face, so layout must hold in it.

### Hierarchy
- **Display** (700, clamp(3rem, 15vw, 8rem), 0.9, 0.03em, uppercase): the sign word. On a phone it drops to clamp(2.5rem, 13.5vw, 3.5rem). The small plate uses clamp(2rem, 9vw, 3rem).
- **Headline** (600, clamp(1.6rem, 7vw, 2.5rem), 1): the level reading on the plate, with its unit at 0.95rem.
- **Wordmark** (700, 1.5rem, 0.06em): the product name in the bar.
- **Title** (700, 1.25rem, 1.1, 0.08em, uppercase): section headings.
- **Label** (600, 1.05rem, 0.08em, uppercase): tabs and buttons. Quiet buttons use 0.92rem.
- **Stage** (700, 0.95rem, 0.1em, uppercase): the name of each signal stage, beside its lamp.
- **Body** (400, 16px, 1.5): reading text, at most 68ch wide. Form labels and the plate's status sentence are 600. The song title is 700 at 1.3rem.
- **Note** (400, 0.9rem): muted helper text. Fact rows use 0.92rem; stage notes 0.82rem; the level axis 0.78rem.

### Named Rules
**The Sign Voice Rule.** Condensed capitals are for the plate, headings, tabs, buttons and stage names. Sentences, values, form labels and notes use the system face in sentence case.

**The Tabular Rule.** Figures are tabular on every page, so changing numbers do not shift their neighbours.

**The Optional Face Rule.** The page must work without the display face. Never block rendering on it, and never size a layout that only fits the condensed width.

## Layout

One centred column, 60rem at most, with a 1rem gutter. The bar spans the full width and holds its content to the same column. The page reads top to bottom in the order of the visitor's questions: the plate, the signal path, the controls, then the song or the facts.

Sections below the plate sit in a grid that is one column on a phone and two equal columns from 46rem, with a 2.5rem gap between columns. Each section heading has 2.25rem above it and 0.6rem below. The page ends with 3rem of wall.

Three breakpoints exist. At 46rem and up, sections pair into two columns. At 30rem and below, the product name takes its own row above the tabs, and the plate becomes one column with the level under the word. At 26rem and below, the signal path tightens its padding and value size. Long values break anywhere instead of pushing the page sideways.

Controls keep a 2.75rem minimum height (2.4rem for quiet buttons) and wrap with a 0.5rem gap.

## Elevation & Depth

The system is flat. No element casts a shadow, and nothing glows. Depth comes from two tones: panel surfaces sit one step lighter than the wall, and the plate is a solid block of colour.

The plate's inset line is drawn with inset box shadows, as paint on the plate, not as lift: a 2px line at 80% opacity, set 5px in from the edge. The line is plate white on green and red, and ink on amber.

### Named Rules
**The Flat Enamel Rule.** Plates and panels are solid colour. No gradient, no glow, no outer shadow, at rest or in any state.

## Shapes

Corners are slightly eased, never round. Plates and the path strip use 6px. Buttons, selects and cover art use 4px. Lamps are 0.7rem squares with 2px corners; a lamp is never a circle.

Lines do the structural work. Controls have a 1.5px ink border (1px for quiet buttons). Panels, fact rows and history rows use 1px rules. The current tab has a 4px underline in plate white; a hovered tab has the same line at half strength. Focus is a 3px outline with a 2px offset: ink on the light wall, amber on the dark wall, plate white inside the bar and the plate.

## Components

### Sign plate
The signature. One per page, first thing under the bar.
- **Shape:** 6px corners, the inset line, padding 1.4rem 1.6rem 1.25rem.
- **States:** green with white text (Standing by, In service, Connecting), red with white text (On air), amber with ink text (No answer, Safe mode, Waiting for setup).
- **Contents on Playback:** the sign word at the left, the level in dBFS at the bottom right, a two-minute level line across the full width with the quiet threshold dashed, an axis row, then one status sentence. The line and dashes take the plate's text colour.
- **Small variant:** word and status sentence only, padding 1.2rem 1.6rem. The System page uses it.
- **Motion:** the plate colour changes over 0.6s with an ease-out curve. Nothing else on the plate moves.

### Signal path
One strip, three stages in signal order: Line in, Stream, Sonos.
- **Style:** panel background, 1px rule border, 6px corners, 1px rules between stages.
- **Stage:** a square lamp, the stage name in the stage style, a 2px connector running to the next stage, the value at 1.15rem and 600, then a note in second ink.
- **Lamp states:** grey off, green ready, red live, amber fault. A live stage also lights its connector red.
- **Motion:** lamps and connectors change colour over 0.6s, matching the plate.

### Buttons
- **Shape:** 4px corners, 1.5px ink border, padding 0.55rem 0.9rem, minimum height 2.75rem, label style.
- **Default:** panel background with ink text.
- **Filled:** green background with plate white text. One per page at most; Playback uses it for Play.
- **Quiet:** smaller (0.92rem, 2.4rem high, 1px border) for secondary actions next to a main pair.
- **Hover:** background becomes ink and text becomes wall, over 0.15s. Filled buttons do the same.
- **Disabled:** 45% opacity with a not-allowed cursor.

### Inputs / Fields
- **Select:** full width, panel background, 1.5px ink border, 4px corners, body face, 2.75rem minimum height.
- **Checkbox:** the native control at 1.15rem, accent green, inline with its 600-weight label.
- **Label:** 600 weight, sentence case, 1rem above and 0.3rem below. A muted note under the field explains when the change applies.
- **Error:** a 600-weight red sentence under the control. No red border on the field.
- **Audio:** the native player at full column width.

### Navigation
- **Bar:** ink background in both themes, plate white text. The product name sits at the left; three tabs sit at the right.
- **Tabs:** label style, no underline text decoration; a 4px bottom line marks the current page.
- **Phone:** the name takes the first row and the tabs the second.

### Facts
A two-column definition list for system counters.
- **Style:** a 9.5rem label column in second ink, the value beside it, 1px rules above and between rows, 0.92rem text.
- **Behaviour:** every counter is shown; nothing collapses or hides.

### Song and history
- **Now playing:** 88px square cover with 4px corners, the title at 1.3rem and 700, the artist, a muted album line, and a plain underlined link.
- **History:** a plain list with a 1px rule above each row.

## Do's and Don'ts

### Do:
- **Do** open every page with one sign plate whose colour and word state the page's answer.
- **Do** keep the four state meanings: green ready, red carrying audio, amber needs attention, grey off.
- **Do** pair every state colour with a word.
- **Do** put ink text on amber and plate white text on green and red.
- **Do** use standard web controls and let them keep their native behaviour.
- **Do** keep additions small. The pages live in firmware flash, so prefer a shared rule in the one stylesheet to a new one.
- **Do** check new layouts in the fallback face, on a 390px phone, and on the dark wall.
- **Do** limit motion to state colour changes of 0.6s, and switch it off for reduced motion.

### Don't:
- **Don't** use plate red for emphasis or decoration. On a plate or lamp it means audio is passing.
- **Don't** add gradients, glows or outer shadows.
- **Don't** add a second filled button to a page.
- **Don't** make the page depend on the display face or on any other internet asset.
- **Don't** set sentences, values or form labels in condensed capitals.
- **Don't** round lamps into dots or controls into pills.
- **Don't** hide system counters behind disclosure controls.
- **Don't** bundle images, icon sets or script libraries into the firmware pages. Cover art comes from the song's own address.
