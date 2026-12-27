import { afterEach, mock, test } from 'node:test';
import assert from 'node:assert/strict';
import { installNativeCopy, writeClipboard, writePendingClipboard } from './clipboard.js';

const GLOBALS = ['window', 'HTMLTextAreaElement', 'KeyboardEvent', 'ClipboardItem'];
const previous = GLOBALS.map(name => globalThis[name]);
afterEach(() => GLOBALS.forEach((name, index) => { globalThis[name] = previous[index]; }));

class FakeInput {
  constructor(onKey) { this.onKey = onKey; }
  // Like the DOM, returns false when a listener canceled the event.
  dispatchEvent(event) { return this.onKey(event) !== 'handled'; }
}

function setup(onKey) {
  const listeners = {};
  globalThis.window = {
    addEventListener(type, listener) { listeners[type] = listener; },
    removeEventListener(type) { delete listeners[type]; },
  };
  globalThis.HTMLTextAreaElement = FakeInput;
  globalThis.KeyboardEvent = class { constructor(type, init) { Object.assign(this, { type }, init); } };
  const stop = installNativeCopy();
  const fire = (type, target = new FakeInput(onKey)) => {
    const event = { type, target, clipboardData: { setData: mock.fn() }, preventDefault: mock.fn() };
    listeners[type](event);
    return event;
  };
  return { fire, listeners, stop };
}

test('a native copy or cut puts what the GPUI action writes in the event', () => {
  const writeText = mock.fn(async () => {});
  const { fire, listeners, stop } = setup(event => {
    if (event.type !== 'keydown') return undefined;
    void writeClipboard(`text of ctrl+${event.key}`, { writeText });
    return 'handled';
  });
  for (const [type, key] of [['copy', 'c'], ['cut', 'x']]) {
    const event = fire(type);
    assert.deepEqual(event.clipboardData.setData.mock.calls[0].arguments, ['text/plain', `text of ctrl+${key}`]);
    assert.equal(event.preventDefault.mock.callCount(), 1);
  }
  assert.equal(writeText.mock.callCount(), 0);
  stop();
  assert.deepEqual(listeners, {});
});

test('a native cut copies where GPUI has no Cut action', () => {
  const { fire } = setup(event => event.type === 'keydown' && event.key === 'c' && void writeClipboard('all of it'));
  const event = fire('cut');
  assert.deepEqual(event.clipboardData.setData.mock.calls[0].arguments, ['text/plain', 'all of it']);
  assert.equal(event.preventDefault.mock.callCount(), 1);
});

test('a native cut does nothing more when the GPUI action writes nothing', () => {
  const { fire } = setup(event => (event.key === 'x' ? 'handled' : undefined));
  const event = fire('cut');
  assert.equal(event.clipboardData.setData.mock.callCount(), 0);
  assert.equal(event.preventDefault.mock.callCount(), 1);
});

test('a native copy keeps its default when GPUI writes nothing or does not own the field', () => {
  const { fire } = setup(() => {});
  assert.equal(fire('copy').preventDefault.mock.callCount(), 0);
  assert.equal(fire('copy', {}).preventDefault.mock.callCount(), 0);
});

function pendingCopy(write) {
  globalThis.ClipboardItem = class { constructor(data) { this.data = data; } };
  const { promise, resolve, reject } = Promise.withResolvers();
  const clipboard = { write: mock.fn(write), writeText: mock.fn(async () => {}) };
  return { clipboard, resolve, reject, copied: writePendingClipboard(promise, clipboard) };
}

test('copying text that is still being prepared starts right away', async () => {
  let written;
  const { clipboard, resolve, copied } = pendingCopy(async ([item]) => {
    written = await (await item.data['text/plain']).text();
  });
  assert.equal(clipboard.write.mock.callCount(), 1);
  resolve('{"é":1}');
  await copied;
  assert.equal(written, '{"é":1}');
  assert.equal(clipboard.writeText.mock.callCount(), 0);
});

test('a refused pending copy falls back to copying the finished text', async () => {
  const { clipboard, resolve, copied } = pendingCopy(async () => {
    throw new DOMException('denied', 'NotAllowedError');
  });
  resolve('{}');
  await copied;
  assert.deepEqual(clipboard.writeText.mock.calls[0].arguments, ['{}']);
});

test('a pending copy reports why its text could not be prepared', async () => {
  const { clipboard, reject, copied } = pendingCopy(async ([item]) => {
    try { await item.data['text/plain']; }
    catch { throw new DOMException('no data', 'DataError'); }
  });
  reject('Invalid JSON5');
  await assert.rejects(copied, error => error === 'Invalid JSON5');
  assert.equal(clipboard.writeText.mock.callCount(), 0);
});
