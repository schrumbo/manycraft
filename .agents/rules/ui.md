---
trigger: glob
globs: "**/src/view/**"
description: UI design language, interaction standards, and Freya traps for src/view.
---

# UI

The design language follows Apple's Human Interface Guidelines on every OS. Design and review every screen with the `apple-design` skill.

Every interactive element needs all of these, or a stated reason:

- Hover, press and focus: build controls from `view/kit` (Button, Row, Field, Menu, …), which carry those states; a custom control draws the same states.
- Keyboard: the action reachable without a mouse, with palette entry and shortcut.
- Pointer: the pointer cursor on clickable controls. Icon-only controls get a tooltip.
- States: disabled, loading, empty, error and selected are designed, not defaulted, in light and dark.
- One ring per tile, priority selection > hover > attention.

Values come from `view/theme.rs` (spacing, radius, font, colors, paint levels), motion from `theme::motion`. New values go into a token, not inline. Text goes through `tr()`.

Feel: the next frame reacts. No blocking work on the UI thread: launching, downloads, auth and instance I/O run off it (`kit::off_thread`). Motion is interruptible, under 300 ms, and absent on frequent keyboard actions.

The standard is Figma. Before designing or changing an interaction, read `~/.claude/skills/app-polish/references/feel.md`; for workflows also `flows.md`, for input `inputs.md`, in the same folder.

## Freya traps

- `min_height` on an auto-height rect adds to the content instead of capping it; use `kit::at_least`.
- `ScrollView` fills its `max_height`; give capped scroll views `.height(Size::auto())`.
- Nodes on one paint layer paint in no fixed order; window-wide overlays use `Layer::OverlayLevel(theme::level::*)`.
- `on_pointer_enter`/`on_pointer_leave` are exclusive: moving onto a child that listens counts as leaving. Hover that must cover children uses `on_pointer_over`/`on_pointer_out`.
- An Input stops every key by default; `kit::Field` passes shortcuts and, with `rows_through()`, list arrows.
- Instance previews are images updated in place; never rebuild the grid per frame.
