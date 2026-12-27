# Browser editor

This directory contains the standalone web app and the browser runtime used by the
browser extensions: GPUI startup, document processing, the parser worker,
font loading, file operations and loading/error surfaces. Rust remains in
the project's `apps/editor/` and `worker/` crates. Their generated WASM bindings
are written to `editor/src/wasm/` and `editor/src/worker-wasm/`.

The public startup API is `startEditor({ initialDocument })` in `src/editor.js`.
The optional document can be a `File`, a response stream, a promise for either,
or `null` to use the editor's example. Response streams supply `name`, `read()`
and `cancel()`; `takePort()` transfers the data channel to the parser worker,
and `close()` releases the control channel. Loading starts after GPUI is ready.

`src/main.js` starts the standalone app. `extensions/editor/src/main.js` passes
the extension's response-host adapter to the same API. Both use `index.html`
from this module, with their own launcher selected by the build configuration;
neither depends on the other launcher or its generated output.

`vite.config.mjs` provides their shared build configuration, including the
compatibility adapters for pinned GPUI-generated bindings in `build/`. Build
dependencies are installed here with `npm ci` using `package-lock.json`. The app
has no npm runtime dependencies.

`src/browser-shortcuts.js` intercepts Ctrl/Cmd+F during the page's keydown capture
phase and opens the existing GPUI search panel through the WASM `open_search`
entry point. This works independently of DOM focus, including when the canvas
or toolbar has focus. Loading overlays and GPUI modal dialogs keep their normal
input guards. Browser chrome, such as the address bar, owns its own shortcuts.

The inline stylesheet in `index.html` selects `--color-scheme` through the
system media query. Setting `data-color-scheme-override="light"` or `"dark"` on `<html>`
overrides that variable. `data-dark-theme` and `data-light-theme` name the themes chosen
in the Theme dialog. Its search finds themes in the Open VSX Registry
(`src/theme-registry.js`), and its Import button accepts VS Code, JetBrains, Zed,
TextMate and Base16 themes. `src/initial-theme.js` restores the saved attributes
before first paint. It is emitted as a separate synchronous script because
Manifest V3 forbids inline JavaScript. `src/color-scheme.js` persists toggle choices and reports
the computed CSS result to GPUI; it does not use JavaScript media queries.
The invisible CSS size signal keeps GPUI synchronized with system changes even
while a manual override is active. Choosing the system scheme clears the
attribute and saved override. `src/theme-controls.js` connects the Theme dialog to the
page; the HTTP client uses it too.

See the [project README](../README.md) for build commands. Existing worker and
document-client tests live beside their implementation here; they are not run
as part of a normal build.
