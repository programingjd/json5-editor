// Editor shortcuts whose defaults belong to the browser (Ctrl+F, Ctrl+R, Ctrl+O,
// Ctrl+S, Ctrl+-/+, F3, ...) must be canceled synchronously during keydown
// whenever an editor owns focus, even if DOM focus moved off the hidden input.
export function installEditorShortcuts(handleShortcut) {
  const keydown = event => {
    if (event.isComposing || event.altKey) return;
    const primary = event.ctrlKey || event.metaKey;
    let key = event.key.toLowerCase();
    if (event.code === 'NumpadAdd') {
      key = '+';
    } else if (event.code === 'NumpadSubtract') {
      key = '-';
    } else if (primary && event.shiftKey && event.code === 'Digit6' && key === '6') {
      // On French AZERTY, the main-keyboard '-' key sits on Digit6 and reports '6' with Shift.
      key = '-';
    }
    const matches =
      (primary && !event.shiftKey
        && ['f', 'r', 'o', 's', 'b', 'i', 'j', 'd', '-', '+', '='].includes(key))
      || (primary && event.shiftKey && ['-', '_', '+', '='].includes(key))
      || (!primary && key === 'f3');
    if (!matches) return;
    if (handleShortcut({ key, shift: event.shiftKey, repeat: event.repeat })) {
      event.preventDefault();
      event.stopImmediatePropagation();
    }
  };
  window.addEventListener('keydown', keydown, { capture: true });
  return () => {
    window.removeEventListener('keydown', keydown, { capture: true });
  };
}

// Leave paste keys to the browser: its paste event carries the text, while
// GPUI's own Paste action has to read the clipboard, which Chrome gates behind
// a permission and Firefox behind a confirmation button.
export function preserveNativePaste(platform = navigator.platform) {
  const mac = /^(mac|ip)/i.test(platform);
  const leaveToBrowser = event => {
    if (event.altKey || event.isComposing) return;
    const primary = mac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey;
    const modified = event.ctrlKey || event.metaKey;
    if ((primary && !event.shiftKey && event.key.toLowerCase() === 'v')
        || (!mac && !modified && event.shiftKey && event.key === 'Insert')) {
      event.stopPropagation();
    }
  };
  const options = { capture: true, passive: true };
  window.addEventListener('keydown', leaveToBrowser, options);
  return () => window.removeEventListener('keydown', leaveToBrowser, options);
}

export function preserveHistoryMouseButtons() {
  const leaveToBrowser = event => {
    if ((event.button === 3 || event.button === 4) && event.target instanceof HTMLCanvasElement) {
      // GPUI cancels pointer events on the canvas. Keep the browser's default
      // history action and leave these presses out of the editor's mouse state.
      event.stopPropagation();
    }
  };
  const options = { capture: true, passive: true };
  window.addEventListener('pointerdown', leaveToBrowser, options);
  window.addEventListener('pointerup', leaveToBrowser, options);
  return () => {
    window.removeEventListener('pointerdown', leaveToBrowser, options);
    window.removeEventListener('pointerup', leaveToBrowser, options);
  };
}

export function preserveNativeContextMenu(consumeCustomContextMenu) {
  let touchContextMenu = false;
  const onPointerDown = event => {
    touchContextMenu = event.target instanceof HTMLCanvasElement && event.pointerType === 'touch';
  };
  const onKeyDown = () => {
    touchContextMenu = false;
  };
  const onContextMenu = event => {
    if (!(event.target instanceof HTMLCanvasElement)) return;
    if (event.pointerType === 'touch'
        || (event.pointerType === undefined && event.button !== 2 && touchContextMenu)) {
      return;
    }
    if (event.button === 2 && consumeCustomContextMenu()) return;
    // GPUI cancels contextmenu on the canvas unconditionally. Stop the event
    // before it reaches the canvas listener so the browser's native menu opens.
    event.stopPropagation();
  };
  const capture = { capture: true };
  const passiveCapture = { capture: true, passive: true };
  window.addEventListener('pointerdown', onPointerDown, passiveCapture);
  window.addEventListener('keydown', onKeyDown, passiveCapture);
  window.addEventListener('contextmenu', onContextMenu, capture);
  return () => {
    window.removeEventListener('pointerdown', onPointerDown, passiveCapture);
    window.removeEventListener('keydown', onKeyDown, passiveCapture);
    window.removeEventListener('contextmenu', onContextMenu, capture);
  };
}
