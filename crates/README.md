# Editor-owned GPUI Kit subset

These private, unpublished crates belong to the JSON5 Editor. Build them through
the workspace in `../Cargo.toml`; no GPUI Kit checkout or Git dependency is required.
They are a subset for the web editor, not a general replacement for GPUI Kit.

The local crates use version `1.1.0` for the editor-specific subset.
The source originated from GPUI Kit 0.7.1,
with upstream changes merged through 1.1.0 for search anchoring, diagnostic hover,
caret visibility and blinking, tooltips, button states, scrollbar hit testing,
focus traps, element bounds, layout direction, fast soft wrap, accessibility,
spacer rows, line decorations and gutter icons, configurable gutter side and order,
editor hit testing, single-line decorations with font-span wrapping, spelling hooks,
`ShowHover`, popover boundaries, radio group roving focus, opt-in `web-threads`
(enabling stable Rust WASM builds), and menu danger, truncation, and accessibility improvements.
The 0.13.0 merge adds opt-in undo grouping, Tab-inserts-tab mode, number mask
and RTL word fixes, keyboard-only focus rings, Markdown/HTML text fixes (footnotes, sup/sub, aligned
blocks, broken images, wrap panics), anchored submenus, context menu `occlude`,
the tooltip move-transition option and default-font probing by resolution.
The 1.0.0 merge migrates to official standalone GPUI `0.3.0` (`gpui`, `gpui_platform_web`,
`gpui_sum_tree`), replaces `instant` with `web-time`, and adds windowed shaping for
long monospace lines, batched multi-edit wrap/fold updates, active block indent guides
across blank/wrapped lines, keyboard focus scrolling (`reveal_tab_focus`), `WindowStateHost`
render decoupling, whole-word search support in `gpui-base`, `VirtualList` overdraw and
device-pixel snapping fixes, single-line space paste / multi-cursor trailing-newline paste,
and `DataTable` selectable-column guards while keeping all local large-file loading,
wrapping, folding, and paste optimizations intact.
The 1.1.0 merge adds grouped undo, partial-indent outdent, bidirectional caret placement,
double and triple clicks beside text, IME commit on blur, Shift+Delete, Ctrl+Insert and
Shift+Insert, additional edits of LSP completions, number fraction digits, `claim_enter` on
controls, tooltips that no longer redraw the window on every mouse move, release of window
and input overlay state, and popup menu geometry. Its Markdown/HTML `TextView` is no longer
part of this subset: hover and diagnostic popovers show plain selectable text with `code`
spans (`component/src/input/popovers`). Upstream's rewrap-on-paint is replaced by the
visible-first wrapping in `base/src/input/editor/display_map/text_wrapper.rs`. Not merged from 1.1.0: list and table
multi-selection, table row keys, dialog layer priorities and touch selection changes.
Upstream features that need code this subset removed are skipped: LSP inlay hints, go-to-definition modifiers, the input
list popup's shortening, dialog IDs, wheel-claiming lists and overscroll bounce,
native desktop driver, and table multi-sort, frozen rows and per-column header
backgrounds. Undo/redo with
nothing to replay stays consumed by the input instead of propagating: no view
here handles it further up, and on the web it would fall through to the
browser's native undo on GPUI's hidden text field.
Measured wrapping reuse is integrated into the editor's cancellable layout jobs.
The GPUI engine is official `gpui` 0.3.0 (with `gpui-pre-macros` 0.3.16 re-exported
through `gpui-kit` for facade-aware derive paths), matching upstream 1.1.0. Windows
open asynchronously: `kit::open_window` returns a task that resolves once the
window exists. `beyond_window.rs` in `base` and `component` is a no-op stand-in
for upstream's GPUI Fast-only popup layers, so their call sites stay unchanged.

- `kit`: application imports, pinned GPUI and web backend re-exports, initialization and window creation.
- `base`: text editing, source/display positions, folding, selection, undo, search,
  scrollbars, focus, popup geometry, motion and selectable text.
- `component`: editor/input presentation, toolbar/status bar, buttons, checkboxes,
  menus, tooltips, themes and their supporting controls.
- `assets`: icons referenced by retained controls, asset loading and JetBrains license information.

The application still owns its toolbar, search panel, pseudo dialogs, status
content and document worker. JSON5 analysis uses `worker/` and `grammar/`;
the main editor does not bundle the framework's native syntax parsers.
Unused component families, gallery/examples, upstream tests and their fixtures,
the component macros crate and unused icons are excluded.
The crates target `wasm32-unknown-unknown`. Context menus use the browser's
GPUI-rendered popup overlay in `component/src/context_menu.rs`.

