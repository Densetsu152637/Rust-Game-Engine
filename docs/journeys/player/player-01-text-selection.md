# player-01-text-selection — Replace part of a name

A keyboard player using a desktop screen reader wants to correct a name.
Start a local game with an enabled text input labelled Name containing
`Aé🦀Z`. Connect the screen reader and use its editable text commands.

| Step | Keyboard or assistive action | Expected result |
| --- | --- | --- |
| 1 | Tab to Name and press Home. | Focus is visible on Name. The reader identifies the field and its value. |
| 2 | Move right once and extend the selection two characters to the right using the reader. | The highlight and reader selection cover only `é🦀`. Focus stays on Name. |
| 3 | Type X and leave the field with Tab. Return with Shift+Tab. | The field displays and reads `AXZ`. |

Repeat step 2 backwards from just before Z. In an empty field the caret
stays at zero until typing. In a password field the accessibility tree
exposes neither the value nor a selection. If the reader disconnects,
reconnect it and repeat from step 1. Check focus and selection contrast
at the game's smallest and largest window sizes, in light and dark themes
where available and at enlarged text scale.

## What changed

2026-12-26 — Step 2 now supports setting the range through AccessKit.
Previously a reader could replace the entire value only.
