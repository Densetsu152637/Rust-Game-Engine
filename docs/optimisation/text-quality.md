# Text selection and translation checks

## Desktop input

A screen reader can select part of a non-password input without replacing
its value. The neutral tree stores `AccessNode::text_selection` as
`(anchor, caret)` in Unicode scalar values. Keep the order when extending a
selection backwards. Equal offsets place the caret.

Use `access_tree_update` for a complete AccessKit update. A field owns one
text run per hard line, including an empty run after a final newline.
Each run records UTF-8 lengths. AccessKit positions count characters within
the run. A selection request must point into runs belonging to the target
field. The UI checks the bounds again when it applies the queued request.
Changing only the selection leaves the text unchanged and emits no
`ui.text_changed` event. Replacing the whole value still moves both
endpoints to the end.

The bridge reports logical lines without glyph positions or soft wrapping.
The [screen reader journey](../journeys/player/player-01-text-selection.md)
covers replacing part of a name.

## Translation review

After loading the catalogs, call `Localizer::variable_mismatches` for each
target locale. Each result names the locale, the shared key and the sorted
`missing` and `extra` names without dollar signs. A translation that changes
`$count` to `$quantity` reports both names. Check absent keys separately
with `missing_report`. A missing catalog returns an error.

The check looks at direct references in Fluent patterns, including
selectors, all branches and call arguments. It checks attributes separately,
counts repeated names once and ignores literal text. It does not expand
message references or infer the arguments of a referenced term.

An idiomatic translation may omit an argument. Keep a reviewed exception in
the project's translation checks for that exact locale, key and missing
name, along with the reason. For example, if French omits `key` in
`items.hint`, exclude only that missing name from the French result.
Still flag extra names and other omissions on the same key. The engine
always returns the complete report and leaves formatting unchanged.
