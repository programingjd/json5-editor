import assert from 'node:assert/strict';
import test from 'node:test';
import { CLIPBOARD_WRITE_EVENT } from '../../editor/src/clipboard.js';
import { createClipboardMonitor } from './clipboard-monitor.js';

function createEmitter() {
  const listeners = new Map();
  return {
    addEventListener(type, fn, options) {
      const capture = Boolean(options?.capture ?? options);
      if (!listeners.has(type)) listeners.set(type, new Set());
      listeners.get(type).add({ fn, capture });
    },
    removeEventListener(type, fn, options) {
      const capture = Boolean(options?.capture ?? options);
      const set = listeners.get(type);
      if (!set) return;
      for (const entry of set) {
        if (entry.fn === fn && entry.capture === capture) {
          set.delete(entry);
        }
      }
    },
    emit(type, event = {}) {
      for (const entry of listeners.get(type) ?? []) {
        entry.fn(event);
      }
    },
    listenerCount(type) {
      return listeners.get(type)?.size ?? 0;
    },
  };
}

function createFakeTimers() {
  let nextId = 1;
  const intervals = new Map();
  const timeouts = new Map();
  return {
    setInterval(fn) {
      const id = nextId++;
      intervals.set(id, fn);
      return id;
    },
    clearInterval(id) {
      intervals.delete(id);
    },
    setTimeout(fn) {
      const id = nextId++;
      timeouts.set(id, fn);
      return id;
    },
    clearTimeout(id) {
      timeouts.delete(id);
    },
    intervalCount() {
      return intervals.size;
    },
    tickIntervals() {
      for (const fn of intervals.values()) fn();
    },
    flushTimeouts() {
      const pending = Array.from(timeouts.values());
      timeouts.clear();
      for (const fn of pending) fn();
    },
  };
}

const flush = async () => {
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();
};

function setupHarness({
  permissionState = 'granted',
  rejectPermissionQuery = false,
  omitReadApi = false,
  readImpl,
} = {}) {
  const target = createEmitter();
  const doc = Object.assign(createEmitter(), {
    visibilityState: 'visible',
    focused: true,
    hasFocus() {
      return this.focused;
    },
  });
  const permission = Object.assign(createEmitter(), { state: permissionState });
  let time = 1000;
  let clipboardText = '';
  let readCalls = 0;
  const changes = [];
  const timers = createFakeTimers();

  const monitor = createClipboardMonitor({
    detect: value => value.startsWith('curl '),
    onChange: available => changes.push(available),
    clipboard: omitReadApi ? {} : {
      readText: () => {
        readCalls += 1;
        if (readImpl) return readImpl(readCalls);
        return Promise.resolve(clipboardText);
      },
    },
    permissions: {
      query: async () => {
        if (rejectPermissionQuery) throw new TypeError('Unsupported');
        return permission;
      },
    },
    target,
    doc,
    now: () => time,
    timers,
    intervalMs: 1250,
  });

  return {
    monitor,
    target,
    doc,
    permission,
    timers,
    changes,
    setClipboard(value) {
      clipboardText = value;
    },
    advance(ms) {
      time += ms;
    },
    get readCalls() {
      return readCalls;
    },
  };
}

test('initial check and polling notify onChange only when command status changes', async () => {
  const h = setupHarness();
  h.setClipboard('curl https://example.com');
  h.monitor.start();
  await flush();

  assert.deepEqual(h.changes, [true]);
  assert.equal(h.timers.intervalCount(), 1);
  const initialReads = h.readCalls;

  h.advance(1250);
  h.timers.tickIntervals();
  await flush();
  assert.equal(h.readCalls, initialReads + 1);
  assert.deepEqual(h.changes, [true]);

  h.setClipboard('plain text');
  h.advance(1250);
  h.timers.tickIntervals();
  await flush();
  assert.deepEqual(h.changes, [true, false]);

  h.monitor.stop();
});

test('Firefox/Safari fallback enables button when permissions.query rejects and readText exists, while returning live or cached text on readFresh', async () => {
  let allowRead = false;
  const h = setupHarness({
    rejectPermissionQuery: true,
    readImpl: () => {
      if (!allowRead) return Promise.reject(new DOMException('blocked', 'NotAllowedError'));
      return Promise.resolve('curl https://live.example');
    },
  });
  h.monitor.start();
  await flush();

  assert.equal(h.readCalls, 0);
  assert.equal(h.timers.intervalCount(), 0);
  assert.deepEqual(h.changes, [true]);

  await h.monitor.record('plain text');
  // Stays enabled even after non-cURL internal write so user can still import external copies via paste bubble.
  assert.deepEqual(h.changes, [true]);

  await h.monitor.record('curl https://cached.example');
  const rejectedPromise = h.monitor.readFresh();
  // readText was invoked synchronously without yielding a microtask first.
  assert.equal(h.readCalls, 1);
  assert.equal(await rejectedPromise, 'curl https://cached.example');

  allowRead = true;
  assert.equal(await h.monitor.readFresh(), 'curl https://live.example');
  assert.equal(h.readCalls, 2);
  assert.deepEqual(h.changes, [true]);

  h.monitor.stop();
});

test('when readText and permissions.query are both unavailable, CLIPBOARD_WRITE_EVENT and record toggle availability', async () => {
  const h = setupHarness({ rejectPermissionQuery: true, omitReadApi: true });
  h.monitor.start();
  await flush();

  assert.equal(h.readCalls, 0);
  assert.deepEqual(h.changes, []);

  h.target.emit(CLIPBOARD_WRITE_EVENT, { detail: { text: 'curl https://example.com' } });
  await flush();
  assert.deepEqual(h.changes, [true]);

  await h.monitor.record('not curl');
  assert.deepEqual(h.changes, [true, false]);

  h.monitor.stop();
});

test('blur and hidden visibility stop polling, while focus bypasses throttle and clears transient granted errors', async () => {
  let failReads = false;
  const h = setupHarness({
    permissionState: 'granted',
    readImpl: () => {
      if (failReads) return Promise.reject(new DOMException('transient', 'NotAllowedError'));
      return Promise.resolve('curl https://example.com');
    },
  });
  h.monitor.start();
  await flush();
  assert.equal(h.timers.intervalCount(), 1);

  h.doc.focused = false;
  h.target.emit('blur');
  assert.equal(h.timers.intervalCount(), 0);

  h.doc.visibilityState = 'hidden';
  h.doc.emit('visibilitychange');
  assert.equal(h.timers.intervalCount(), 0);

  failReads = true;
  h.doc.visibilityState = 'visible';
  h.doc.focused = true;
  const readsBeforeFocus = h.readCalls;
  h.target.emit('focus');
  await flush();
  assert.equal(h.readCalls, readsBeforeFocus + 1);
  assert.equal(h.timers.intervalCount(), 0);

  failReads = false;
  h.target.emit('focus');
  await flush();
  assert.equal(h.readCalls, readsBeforeFocus + 2);
  assert.equal(h.timers.intervalCount(), 1);

  h.monitor.stop();
});

test('prompt state calls readText synchronously on pointerdown, click, and keydown, and suppresses repeats after gesture dismissal until permission change', async () => {
  let rejectRead = true;
  const h = setupHarness({
    permissionState: 'prompt',
    readImpl: () => {
      if (rejectRead) return Promise.reject(new DOMException('prompt dismissed', 'NotAllowedError'));
      return Promise.resolve('curl https://example.com/ok');
    },
  });
  h.monitor.start();
  await flush();

  // Startup non-gesture check rejected and stopped polling.
  assert.equal(h.readCalls, 1);
  assert.equal(h.timers.intervalCount(), 0);

  // Focusing recovers from non-gesture failure while prompt is not gestureBlocked.
  h.target.emit('focus');
  await flush();
  assert.equal(h.readCalls, 2);

  // User gesture (pointerdown) invokes readText synchronously; if dismissed while prompt, sets gestureBlocked.
  h.target.emit('pointerdown');
  assert.equal(h.readCalls, 3);
  await flush();
  assert.equal(h.timers.intervalCount(), 0);

  // Further focus, click, or keydown events do not spam prompts while gestureBlocked in prompt state.
  h.target.emit('focus');
  h.target.emit('click');
  h.target.emit('keydown');
  await flush();
  assert.equal(h.readCalls, 3);

  // Changing permission resets gestureBlocked; keydown invokes readText synchronously even when blocked previously.
  rejectRead = false;
  h.permission.emit('change');
  await flush();
  assert.equal(h.readCalls, 4);
  assert.deepEqual(h.changes, [true]);
  assert.equal(h.timers.intervalCount(), 1);

  // Also test direct keydown recovery when blocked after a non-gesture failure.
  rejectRead = true;
  h.advance(1250);
  h.timers.tickIntervals();
  await flush();
  assert.equal(h.readCalls, 5);
  assert.equal(h.timers.intervalCount(), 0);

  rejectRead = false;
  h.setClipboard('curl https://example.com/key');
  h.target.emit('keydown');
  assert.equal(h.readCalls, 6);
  await flush();

  h.monitor.stop();
});

test('newer record() is not overwritten by a slower in-flight readText()', async () => {
  let resolveSlowRead;
  const h = setupHarness({
    permissionState: 'granted',
    readImpl: () => new Promise(resolve => {
      resolveSlowRead = resolve;
    }),
  });
  h.monitor.start();
  await flush();
  assert.equal(h.readCalls, 1);

  await h.monitor.record('curl https://copied-in-app.example');
  assert.deepEqual(h.changes, [true]);

  resolveSlowRead('old non-curl clipboard text');
  await flush();
  assert.deepEqual(h.changes, [true]);

  h.monitor.stop();
});

test('denied permission never reads clipboard until permission changes', async () => {
  const h = setupHarness({ permissionState: 'denied' });
  h.setClipboard('curl https://example.com');
  h.monitor.start();
  await flush();

  h.target.emit('focus');
  h.target.emit('pointerdown');
  h.target.emit('click');
  h.target.emit('keydown');
  await flush();
  assert.equal(h.readCalls, 0);
  assert.equal(h.timers.intervalCount(), 0);

  h.permission.state = 'granted';
  h.permission.emit('change');
  await flush();
  assert.equal(h.readCalls, 1);
  assert.deepEqual(h.changes, [true]);

  h.monitor.stop();
});

test('stop clears active timers and detaches all listeners including click and keydown', async () => {
  const h = setupHarness();
  h.monitor.start();
  await flush();

  assert.equal(h.timers.intervalCount(), 1);
  assert.ok(h.target.listenerCount('focus') > 0);
  assert.ok(h.target.listenerCount('click') > 0);
  assert.ok(h.target.listenerCount('keydown') > 0);
  assert.ok(h.doc.listenerCount('visibilitychange') > 0);
  assert.ok(h.permission.listenerCount('change') > 0);

  h.monitor.stop();
  assert.equal(h.timers.intervalCount(), 0);
  assert.equal(h.target.listenerCount('focus'), 0);
  assert.equal(h.target.listenerCount('blur'), 0);
  assert.equal(h.target.listenerCount('pointerenter'), 0);
  assert.equal(h.target.listenerCount('pointerdown'), 0);
  assert.equal(h.target.listenerCount('click'), 0);
  assert.equal(h.target.listenerCount('keydown'), 0);
  assert.equal(h.target.listenerCount(CLIPBOARD_WRITE_EVENT), 0);
  assert.equal(h.doc.listenerCount('visibilitychange'), 0);
  assert.equal(h.doc.listenerCount('copy'), 0);
  assert.equal(h.doc.listenerCount('cut'), 0);
  assert.equal(h.permission.listenerCount('change'), 0);
});
