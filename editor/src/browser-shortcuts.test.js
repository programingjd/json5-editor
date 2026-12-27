import { afterEach, mock, test } from 'node:test';
import assert from 'node:assert/strict';
import {
  installEditorShortcuts, preserveNativeContextMenu, preserveNativePaste,
} from './browser-shortcuts.js';

class FakeCanvas {}

let restoreGlobals = () => {};
afterEach(() => {
  restoreGlobals();
  restoreGlobals = () => {};
});

function setupDom() {
  const previousWindow = globalThis.window;
  const previousCanvas = globalThis.HTMLCanvasElement;
  const listeners = [];
  globalThis.HTMLCanvasElement = FakeCanvas;
  globalThis.window = {
    addEventListener(type, listener, options) {
      listeners.push({ type, listener, capture: !!options?.capture });
    },
    removeEventListener(type, listener, options) {
      const capture = !!options?.capture;
      const index = listeners.findIndex(
        entry => entry.type === type && entry.listener === listener && entry.capture === capture,
      );
      if (index >= 0) listeners.splice(index, 1);
    },
  };
  restoreGlobals = () => {
    globalThis.window = previousWindow;
    globalThis.HTMLCanvasElement = previousCanvas;
  };
  const dispatchEvent = (type, event = {}) => {
    let stopped = false;
    let prevented = false;
    let immediateStopped = false;
    const dispatched = {
      ...event,
      stopPropagation() { stopped = true; },
      preventDefault() { prevented = true; },
      stopImmediatePropagation() { immediateStopped = true; },
    };
    for (const entry of [...listeners]) {
      if (entry.type === type && entry.capture) entry.listener(dispatched);
    }
    return { stopped, prevented, immediateStopped };
  };
  return {
    listeners,
    dispatch(type, event = {}) {
      return dispatchEvent(type, event).stopped;
    },
    dispatchEvent,
  };
}

test('leaves paste keys to the browser without canceling them', () => {
  const { dispatchEvent, listeners } = setupDom();
  const stop = preserveNativePaste('Win32');
  const key = (name, modifiers = {}) => dispatchEvent('keydown', { key: name, ...modifiers });
  for (const event of [
    key('v', { ctrlKey: true }), key('V', { ctrlKey: true }),
    key('Insert', { shiftKey: true }),
  ]) {
    assert.deepEqual(event, { stopped: true, prevented: false, immediateStopped: false });
  }
  for (const event of [
    key('v'), key('v', { metaKey: true }), key('v', { ctrlKey: true, shiftKey: true }), key('v', { ctrlKey: true, altKey: true }),
    key('v', { ctrlKey: true, isComposing: true }), key('c', { ctrlKey: true }),
    key('Insert'), key('Insert', { ctrlKey: true }),
  ]) {
    assert.equal(event.stopped, false);
  }
  stop();
  assert.equal(listeners.length, 0);
});

test('leaves only Cmd+V to the browser on macOS', () => {
  const { dispatchEvent } = setupDom();
  const stop = preserveNativePaste('MacIntel');
  const key = (name, modifiers = {}) => dispatchEvent('keydown', { key: name, ...modifiers });
  assert.equal(key('v', { metaKey: true }).stopped, true);
  assert.equal(key('v', { ctrlKey: true }).stopped, false);
  assert.equal(key('Insert', { shiftKey: true }).stopped, false);
  stop();
});

test('allows the native context menu on the canvas when no custom menu was claimed', () => {
  const { dispatch } = setupDom();
  const consume = mock.fn(() => false);
  const stop = preserveNativeContextMenu(consume);
  const stopped = dispatch('contextmenu', { target: new FakeCanvas(), button: 2, pointerType: 'mouse' });
  assert.equal(stopped, true);
  assert.equal(consume.mock.callCount(), 1);
  stop();
});

test('lets GPUI suppress the native context menu when a custom menu was claimed', () => {
  const { dispatch } = setupDom();
  const consume = mock.fn(() => true);
  const stop = preserveNativeContextMenu(consume);
  const stopped = dispatch('contextmenu', { target: new FakeCanvas(), button: 2, pointerType: 'mouse' });
  assert.equal(stopped, false);
  assert.equal(consume.mock.callCount(), 1);
  stop();
});

test('keeps GPUI suppression for touch long-press contextmenu events', () => {
  const { dispatch } = setupDom();
  const consume = mock.fn(() => false);
  const stop = preserveNativeContextMenu(consume);
  const stopped = dispatch('contextmenu', { target: new FakeCanvas(), button: 0, pointerType: 'touch' });
  assert.equal(stopped, false);
  assert.equal(consume.mock.callCount(), 0);
  stop();
});

test('keeps GPUI suppression for legacy MouseEvent touch long-press without blocking keyboard menus', () => {
  const { dispatch } = setupDom();
  const consume = mock.fn(() => false);
  const stop = preserveNativeContextMenu(consume);
  const canvas = new FakeCanvas();
  dispatch('pointerdown', { target: canvas, pointerType: 'touch' });
  assert.equal(dispatch('contextmenu', { target: canvas, button: 0 }), false);
  assert.equal(consume.mock.callCount(), 0);
  dispatch('keydown', { key: 'ContextMenu' });
  assert.equal(dispatch('contextmenu', { target: canvas, button: 0 }), true);
  assert.equal(consume.mock.callCount(), 0);
  stop();
});

test('allows non-secondary-button contextmenu events without consuming a right-click claim', () => {
  const { dispatch } = setupDom();
  const consume = mock.fn(() => true);
  const stop = preserveNativeContextMenu(consume);
  const stopped = dispatch('contextmenu', { target: new FakeCanvas(), button: 0, pointerType: '' });
  assert.equal(stopped, true);
  assert.equal(consume.mock.callCount(), 0);
  stop();
});

test('ignores contextmenu events outside the canvas and unregisters on cleanup', () => {
  const { dispatch, listeners } = setupDom();
  const consume = mock.fn(() => false);
  const stop = preserveNativeContextMenu(consume);
  assert.equal(dispatch('contextmenu', { target: {}, button: 2, pointerType: 'mouse' }), false);
  assert.equal(consume.mock.callCount(), 0);
  stop();
  assert.equal(listeners.length, 0);
});

test('installEditorShortcuts intercepts handled editor shortcuts and leaves unhandled or browser shortcuts intact', () => {
  const { dispatchEvent, listeners } = setupDom();
  const seen = [];
  const stop = installEditorShortcuts(shortcut => {
    seen.push(shortcut);
    return shortcut.key !== 'd';
  });

  for (const [key, modifiers] of [
    ['f', { ctrlKey: true }],
    ['r', { ctrlKey: true }],
    ['o', { ctrlKey: true }],
    ['s', { ctrlKey: true }],
    ['-', { ctrlKey: true, shiftKey: true }],
    ['_', { ctrlKey: true, shiftKey: true }],
    ['+', { ctrlKey: true, shiftKey: true }],
    ['=', { ctrlKey: true, shiftKey: true }],
    ['6', { ctrlKey: true, shiftKey: true, code: 'Digit6' }],
    ['+', { ctrlKey: true, shiftKey: true, code: 'NumpadAdd' }],
    ['-', { ctrlKey: true, shiftKey: true, code: 'NumpadSubtract' }],
    ['F3', {}],
    ['F3', { shiftKey: true }],
  ]) {
    const result = dispatchEvent('keydown', { key, ...modifiers, repeat: false });
    assert.equal(result.prevented, true);
    assert.equal(result.immediateStopped, true);
  }

  const unhandled = dispatchEvent('keydown', { key: 'd', ctrlKey: true, repeat: false });
  assert.equal(unhandled.prevented, false);
  assert.equal(unhandled.immediateStopped, false);

  const countBeforeIgnored = seen.length;
  for (const event of [
    { key: 'R', ctrlKey: true, shiftKey: true },
    { key: 'I', ctrlKey: true, shiftKey: true },
    { key: 'f', ctrlKey: true, altKey: true },
    { key: 'f', ctrlKey: true, isComposing: true },
  ]) {
    const result = dispatchEvent('keydown', event);
    assert.equal(result.prevented, false);
    assert.equal(result.immediateStopped, false);
  }
  assert.equal(seen.length, countBeforeIgnored);

  stop();
  assert.equal(listeners.length, 0);
});
