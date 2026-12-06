import { CLIPBOARD_WRITE_EVENT } from '../../editor/src/clipboard.js';

const CHECK_INTERVAL_MS = 1250;
const MIN_CHECK_GAP_MS = 250;
const COPY_SETTLE_MS = 50;

// Tracks whether the system clipboard holds a command the app can import.
//
// `detect` classifies clipboard text and `onChange` hears about every change of
// that answer, never about repeats. Both run after the caller's stack unwinds,
// so they may call into WASM from any browser event.
//
// Reads are never forced on a browser that cannot report the clipboard-read
// permission. Firefox and Safari answer a script read with a paste bubble, which
// would show on every poll; when `permissions.query({ name: 'clipboard-read' })`
// is unsupported and `clipboard.readText` is available, the button remains
// enabled so clicking it can read synchronously inside the click gesture.
export function createClipboardMonitor({
  detect,
  onChange,
  clipboard = globalThis.navigator?.clipboard,
  permissions = globalThis.navigator?.permissions,
  target = globalThis.window,
  doc = globalThis.document,
  now = () => Date.now(),
  timers = globalThis,
  intervalMs = CHECK_INTERVAL_MS,
}) {
  let text = '';
  let available = false;
  let running = false;
  let permission;
  let permissionUnsupported = false;
  // The browser refused a read. Wait for focus or a user gesture before asking again.
  let blocked = false;
  // A read inside a direct user gesture was refused while in 'prompt' state.
  let gestureBlocked = false;
  let readToken = 0;
  let reading;
  let lastCheck = -Infinity;
  let interval;
  const cleanups = [];

  const listen = (eventTarget, type, handler, options) => {
    if (!eventTarget?.addEventListener) return;
    eventTarget.addEventListener(type, handler, options);
    cleanups.push(() => eventTarget.removeEventListener(type, handler, options));
  };
  const visible = () => doc?.visibilityState === 'visible';
  const focused = () => doc?.hasFocus?.() ?? true;
  const active = () => running && visible() && focused();
  const hasReadApi = () => typeof clipboard?.readText === 'function';
  const canRead = () => hasReadApi()
    && permission !== undefined && permission.state !== 'denied';

  const setAvailable = next => {
    if (next === available) return;
    available = next;
    onChange(next);
  };

  const apply = value => {
    text = value;
    if (permissionUnsupported && hasReadApi()) {
      setAvailable(true);
      return;
    }
    let next = false;
    try { next = Boolean(detect(value)); } catch { /* Treat unreadable text as not a command. */ }
    setAvailable(next);
  };

  // Invoke `clipboard.readText()` synchronously so browsers preserve transient
  // user activation for permission prompts and native paste bubbles.
  const readText = ({ fromGesture = false } = {}) => {
    if (reading) return reading;
    const token = ++readToken;
    let request;
    try {
      request = clipboard.readText();
    } catch {
      blocked = true;
      if (fromGesture && permission?.state === 'prompt') gestureBlocked = true;
      syncTimer();
      return Promise.resolve();
    }
    const promise = Promise.resolve(request).then(
      value => {
        blocked = false;
        gestureBlocked = false;
        if (running && token === readToken) apply(typeof value === 'string' ? value : '');
      },
      () => {
        // NotAllowedError, SecurityError, or a document without focus.
        blocked = true;
        if (fromGesture && permission?.state === 'prompt') gestureBlocked = true;
        syncTimer();
      },
    ).finally(() => {
      if (reading === promise) reading = undefined;
    });
    reading = promise;
    return promise;
  };

  const check = async () => {
    if (!active() || blocked || !canRead()) return;
    const time = now();
    if (time - lastCheck < MIN_CHECK_GAP_MS) return;
    lastCheck = time;
    await readText();
  };

  const syncTimer = () => {
    if (active() && canRead() && !blocked) {
      interval ??= timers.setInterval(() => void check(), intervalMs);
    } else if (interval !== undefined) {
      timers.clearInterval(interval);
      interval = undefined;
    }
  };

  const recheck = () => {
    syncTimer();
    void check();
  };
  const onFocus = () => {
    if (visible()) {
      if (permission?.state === 'granted' || (permission?.state === 'prompt' && !gestureBlocked)) {
        blocked = false;
      }
      lastCheck = -Infinity;
    }
    recheck();
  };
  const onCopy = () => {
    timers.setTimeout(() => {
      lastCheck = -Infinity;
      recheck();
    }, COPY_SETTLE_MS);
  };
  const onGesture = () => {
    if (!running || !canRead()) return;
    if (!blocked && permission?.state !== 'prompt') return;
    if (permission?.state === 'prompt' && gestureBlocked) return;
    blocked = false;
    lastCheck = now();
    void readText({ fromGesture: true });
    syncTimer();
  };

  // Writes from the app itself carry their text, so no read or permission is needed.
  const record = async value => {
    const token = ++readToken;
    await Promise.resolve();
    if (running && token === readToken && typeof value === 'string') apply(value);
  };

  const watchPermission = async () => {
    if (typeof permissions?.query !== 'function') {
      permissionUnsupported = true;
      await Promise.resolve();
      if (running && hasReadApi()) setAvailable(true);
      return;
    }
    try {
      const status = await permissions.query({ name: 'clipboard-read' });
      if (!running) return;
      if (!status) {
        permissionUnsupported = true;
        if (hasReadApi()) setAvailable(true);
        return;
      }
      permission = status;
      const onPermission = () => {
        if (status.state !== 'denied') {
          blocked = false;
          gestureBlocked = false;
          lastCheck = -Infinity;
        }
        recheck();
      };
      status.addEventListener?.('change', onPermission);
      cleanups.push(() => status.removeEventListener?.('change', onPermission));
    } catch {
      // Firefox and Safari reject the clipboard-read permission query.
      permissionUnsupported = true;
      if (running && hasReadApi()) setAvailable(true);
    }
  };

  return {
    start() {
      if (running) return;
      running = true;
      listen(target, 'focus', onFocus);
      listen(target, 'blur', syncTimer);
      listen(target, 'pointerenter', recheck, { capture: true });
      listen(target, 'pointerdown', onGesture, { capture: true });
      listen(target, 'click', onGesture, { capture: true });
      listen(target, 'keydown', onGesture, { capture: true });
      listen(target, CLIPBOARD_WRITE_EVENT, event => void record(event.detail?.text));
      listen(doc, 'visibilitychange', onFocus);
      listen(doc, 'copy', onCopy);
      listen(doc, 'cut', onCopy);
      void watchPermission().then(() => {
        if (running && !permissionUnsupported) recheck();
      });
    },
    stop() {
      running = false;
      for (const cleanup of cleanups.splice(0)) cleanup();
      syncTimer();
    },
    record,
    // Reads synchronously for a click that wants the command. A refused read falls
    // back to the last text seen, which is what the app itself copied.
    readFresh() {
      if (hasReadApi()) {
        const token = ++readToken;
        try {
          return Promise.resolve(clipboard.readText()).then(
            value => {
              if (typeof value === 'string') {
                if (running && token === readToken) apply(value);
                return value;
              }
              return text;
            },
            () => text,
          );
        } catch {
          return Promise.resolve(text);
        }
      }
      return Promise.resolve(text);
    },
  };
}
