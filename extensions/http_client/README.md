# HTTP Client browser extension

Builds separate Manifest V3 extensions for Chromium and Firefox that run the
GPUI HTTP Client directly inside an extension tab, without requiring the local
proxy binary.

- `dist/`: Chrome, Edge, and compatible Chromium 128+ browsers, using
  `declarativeNetRequest` session rules and observational `webRequest`.
- `dist-firefox/`: Firefox Desktop 140+, using `webRequestBlocking` to rewrite
  restricted request headers and read raw response headers.

## Build and load

Install the shared build dependencies with `npm ci` in the repository's
`editor/` directory. From this extension directory, run either build script:

```shell
scripts/build.bat
```

or

```shell
sh scripts/build.sh
```

Both scripts rebuild the `http_client` WASM bundle once and package both
`dist/` and `dist-firefox/`. To repackage JavaScript and manifest changes
without rebuilding WASM, run:

```shell
npm run build
```

To run the transport unit tests:

```shell
npm test
```

For Chromium, open `chrome://extensions` or `edge://extensions`, enable
**Developer mode**, choose **Load unpacked**, and select
`extensions/http_client/dist/` from the repository root.

You can also drop `chrome-extension-unpacked.zip` on that page. The `key` in
`manifest.template.json` gives the Chromium extension a fixed ID, so loading a
newer build from any folder or ZIP updates the installed one instead of adding a
second copy. Do not change it: a different key is a different extension with its
own empty storage.

For Firefox, open `about:debugging#/runtime/this-firefox`, choose
**Load Temporary Add-on**, and select
`extensions/http_client/dist-firefox/manifest.json` from the repository root.
Allow access to target hosts when Firefox prompts on send.

## Themes

**Theme** in the overflow menu opens the same dialog as in the JSON5 editor: a light and
a dark theme, a search in the Open VSX Registry (<https://open-vsx.org>), and an
import of theme files. Only the search sends requests, and they contain nothing but the
search text and theme names.

## Requests, headers, and CORS

Extension pages hold `http://*/*` and `https://*/*` host permissions, so outbound
`fetch()` requests bypass page CORS and preflight restrictions. Each request
runs with `credentials: 'omit'`, `cache: 'no-store'`, and manual redirect
handling up to 10 hops so user cookies and redirects stay under explicit
control without reading or writing the browser's personal cookie jar:

- Implicit `Origin` headers added by the browser are removed unless the request
  explicitly supplies an `Origin` header.
- Fetch-forbidden headers such as `Cookie`, `User-Agent`, `Referer`, and
  `Accept-Encoding` are applied via per-hop `declarativeNetRequest` session rules
  on Chromium or `webRequestBlocking` on Firefox.
- Raw response headers, `Set-Cookie`, `Location`, status lines, and request/response
  timeline timestamps are captured via `webRequest`.

Browser `fetch()` cannot transmit a request body on `GET`/`HEAD`, cannot open
`CONNECT`/`TRACE`/`TRACK` requests, and Chromium `declarativeNetRequest` cannot
override `Host` or `Content-Length`. Use the standalone proxy binary if you need
raw TCP-level overrides for those cases.

## Multi-tab storage model

Everything is saved in the extension's IndexedDB database (`gpui-http-client.v1`),
including request bodies and binary attachments.

- **Shared across all open extension tabs**: closed History, open tabs that have
  been run (without duplicating inside the browser tab that currently owns them,
  and preserved in History if that browser tab closes), Archived requests, Tags,
  Settings / Defaults, and retention policy. Changes in one tab sync to other open
  tabs via a `BroadcastChannel`. Clearing History keeps the requests that are open
  in any tab.
- **Isolated per extension tab**: Open tabs and active drafts, saved under the
  browser tab's own window ID. Only that ID lives in `sessionStorage`, so
  reloading a tab restores its own open tabs, while opening a second extension
  tab starts fresh without copying or overwriting another window's open tabs
  (unrun drafts stay private to their tab).
- **Coordination**: each extension tab holds a Web Lock for as long as it is
  open, so the other tabs can tell when it has closed or crashed.
  Imports and exports also take a Web Lock, so only one runs at a time across
  tabs.
