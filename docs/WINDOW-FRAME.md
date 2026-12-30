# Linux window frame

The app uses GPUI client-side decorations (`WindowDecorations::Client`). The frame — the one-pixel border, the
shadow and the resize hit zones — is drawn once, by `Root` of gpui-component, with its default client inset of
20 px. The app does not call `gpui_component::window_border()` and does not set an inset of its own.

**Do not add a second frame.** An own frame with another shadow size switched `set_client_inset` between 20 and 0
on every frame. On X11 that is `_GTK_FRAME_EXTENTS`: mutter reconfigured the window twice, GPUI refreshed on every
ConfigureNotify, and any frame was followed by 1.5–12 s of full redraws at about half a core. The comment is in
`crates/app/src/workspace.rs`.

The window background is transparent on Linux (`WindowBackgroundAppearance::Transparent` in
`crates/app/src/background.rs`); with an opaque one the outer gutter shows as a solid matte. At a tiled edge the
component removes the padding and the border of that edge.

Headless builds and Xvfb checks can verify compilation and rendering paths but
cannot establish how a real desktop compositor presents transparency, shadows,
resize gestures, or tiling. Those details still need visual confirmation on a
Linux desktop session.

## Rounded corners (GNOME skin)

The GNOME skin rounds the window corners to 15 px, the `--window-radius` of libadwaita.
Two parts make this work:

- gpui-component draws the frame's border and shadow with `Theme::window_radius`, which
  `theme::apply_resolved` sets for the skin. The outline keeps a neutral `Theme::window_border`.
- GPUI clips children to a rectangle only, so the app rounds every background that touches
  a corner itself: the workspace surface, the title bar, the wizard layer (`theme::window_corners`),
  the dimming layer under a dialog, and the strip at the bottom of the window (`theme::window_bottom`). The `Root` surface background is transparent and the window
  uses `WindowBackgroundAppearance::Transparent` on Linux.

Corners next to a tiled edge, and all corners of a maximized or fullscreen window, stay
square. Other skins keep a radius of 0.
