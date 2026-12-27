// Native clipboard access and the fallback both run after Rust event borrows
// unwind. Firefox can omit navigator.clipboard in an HTTP-embedded viewer.
export const CLIPBOARD_WRITE_EVENT = 'gpui-clipboard-write';

// Receives the text of a copy that a browser command started.
let nativeCopy;
// The field `copyText` copies from.
let copyField;

export async function writeClipboard(text, clipboard) {
  if (nativeCopy) await nativeCopy(text);
  else await copyText(text, clipboard);
  // Hosts cannot always read the clipboard back. Tell them what was written.
  if (typeof globalThis.dispatchEvent === 'function' && typeof CustomEvent === 'function') {
    globalThis.dispatchEvent(new CustomEvent(CLIPBOARD_WRITE_EVENT, { detail: { text } }));
  }
}

// Copies text that is still being prepared. Browsers only allow a copy shortly
// after a click or key press, so the write starts now and waits for the text.
export async function writePendingClipboard(pending, clipboard) {
  if (typeof clipboard?.write === 'function' && typeof ClipboardItem === 'function') {
    try {
      const blob = pending.then(text => new Blob([text], { type: 'text/plain' }));
      await clipboard.write([new ClipboardItem({ 'text/plain': blob })]);
      return;
    } catch {
      // Reports the preparation's own error below, or tries the other ways to copy.
    }
  }
  await writeClipboard(await pending, clipboard);
}

// The browser's own Copy and Cut commands, as in its Edit menu, act on GPUI's
// hidden textarea, which only holds the end of a large selection. Run the GPUI
// action instead and put what it writes in the event.
export function installNativeCopy() {
  const onCopy = event => {
    const input = event.target;
    if (nativeCopy || !event.clipboardData || input === copyField
        || !(input instanceof HTMLTextAreaElement)) return;
    let text;
    nativeCopy = value => { text = value; };
    // Returns whether GPUI had an action for the key.
    const run = (key, code) => {
      const press = { key, code, bubbles: true, cancelable: true };
      const unhandled = input.dispatchEvent(new KeyboardEvent('keydown', { ...press, ctrlKey: true }));
      input.dispatchEvent(new KeyboardEvent('keyup', press));
      return !unhandled;
    };
    let handled;
    try {
      // A read-only editor has no Cut: copy.
      handled = (event.type === 'cut' && run('x', 'KeyX')) || run('c', 'KeyC');
    } finally {
      nativeCopy = undefined;
    }
    if (text) event.clipboardData.setData('text/plain', text);
    if (text || handled) event.preventDefault();
  };
  window.addEventListener('copy', onCopy, { capture: true });
  window.addEventListener('cut', onCopy, { capture: true });
  return () => {
    window.removeEventListener('copy', onCopy, { capture: true });
    window.removeEventListener('cut', onCopy, { capture: true });
  };
}

async function copyText(text, clipboard) {
  await Promise.resolve();
  if (typeof clipboard?.writeText === 'function') {
    try {
      await clipboard.writeText(text);
      return;
    } catch (error) {
      if (!['NotAllowedError', 'SecurityError'].includes(error.name)) throw error;
    }
  }

  const previousFocus = document.activeElement;
  const selection = window.getSelection();
  const ranges = [];
  for (let index = 0; index < (selection?.rangeCount ?? 0); index++) {
    ranges.push(selection.getRangeAt(index).cloneRange());
  }
  const field = document.createElement('textarea');
  field.value = text;
  field.readOnly = true;
  field.tabIndex = -1;
  field.setAttribute('aria-label', 'Copy text');
  Object.assign(field.style, { position: 'fixed', left: '-10000px', top: '0', opacity: '0' });
  document.body.append(field);
  copyField = field;
  try {
    field.focus({ preventScroll: true });
    field.select();
    if (!document.execCommand('copy')) throw new Error('The browser refused to copy editor text');
  } finally {
    copyField = undefined;
    field.remove();
    if (selection) {
      selection.removeAllRanges();
      for (const range of ranges) selection.addRange(range);
    }
    if (previousFocus?.isConnected) previousFocus.focus({ preventScroll: true });
  }
}
