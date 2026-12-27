import { DocumentClient } from './document-client.js';
import { createProcessingIndicators } from './processing-indicators.js';
import { loadFonts } from './font-loader.js';
import sbomUrl from '../../assets/sbom.json?url';
import './fonts.css';
import './processing-indicators.css';
import { mountEditorShell } from './editor-shell.js';
import './editor-shell.css';
import { readColorScheme, readCustomThemes } from './color-scheme.js';
import {
  installEditorShortcuts, preserveHistoryMouseButtons, preserveNativeContextMenu, preserveNativePaste,
} from './browser-shortcuts.js';
import { installNativeCopy, writePendingClipboard } from './clipboard.js';
import { applyColorScheme, installThemeControls } from './theme-controls.js';

export function reportEditorError(error) {
  console.error('JSON5 editor:', error);
  const output = document.getElementById('error');
  output.textContent = `JSON5 editor\n${error?.stack ?? error}`;
  output.style.display = 'grid';
}

function download(name, content) {
  const url = URL.createObjectURL(new Blob([content], { type: 'application/json;charset=utf-8' }));
  const link = document.createElement('a');
  link.href = url;
  link.download = name;
  link.click();
  URL.revokeObjectURL(url);
}

// Both launchers pass their startup document explicitly; the editor owns the
// worker, GPUI lifecycle and file actions after startup.
export async function startEditor({ initialDocument = null } = {}) {
  mountEditorShell();
  const startup = performance.now();
  const fileInput = document.createElement('input');
  fileInput.type = 'file';
  fileInput.accept = '.json,.json5,application/json,text/json';
  fileInput.hidden = true;
  document.body.append(fileInput);

  let wasmModule = null;
  const wasmReady = import('./wasm/gpui_json5_editor_web.js').then(async (wasm) => {
    await wasm.default();
    wasmModule = wasm;
    return wasm;
  });
  const stopEditorShortcuts = installEditorShortcuts(({ key, shift, repeat }) => {
    if (!document.getElementById('document-loading').hidden) return true;
    if (!wasmModule) return true;
    return wasmModule.handle_editor_shortcut(key, shift, repeat);
  });
  const onSearchRequested = () => {
    if (!document.getElementById('document-loading').hidden) return;
    queueMicrotask(() => {
      void wasmReady.then(wasm => wasm.open_search()).catch(reportEditorError);
    });
  };
  window.addEventListener('gpui-json5-search', onSearchRequested);
  const stopPreservingHistoryMouseButtons = preserveHistoryMouseButtons();
  const stopPreservingPaste = preserveNativePaste();
  const stopNativeCopy = installNativeCopy();
  const [wasm, fonts, hostedDocument] = await Promise.all([
    wasmReady,
    loadFonts(),
    initialDocument,
  ]);
  const assetsReady = performance.now();
  let startupDocument = hostedDocument;
  const indicators = createProcessingIndicators(
    () => documents.abortOpen({ download: true }),
    () => documents.cancelAction(),
  );
  // Set while the save dialog waits for text to copy instead of download.
  let pendingCopy = null;
  const deliver = (name, content) => {
    if (pendingCopy) pendingCopy.resolve(content);
    else download(name, content);
  };
  const documents = new DocumentClient(wasm, deliver, reportEditorError, {
    onLoading: indicators.loading,
    onParsing: indicators.parsing,
    onAction: indicators.action,
    onActionDone: (result) => {
      wasm.finish_document_action(
        result.revision ?? 0,
        !!result.changed,
        !!result.cancelled,
        result.preparedId ?? 0,
        !!result.hasSelection,
        result.selectionStart ?? 0,
        result.selectionEnd ?? 0,
        result.error ?? '',
      );
    },
    onSaved: (name) => {
      if (!pendingCopy) wasm.finish_save(name, '');
    },
    onSaveError: (error) => {
      if (pendingCopy) pendingCopy.reject(error);
      else wasm.finish_save('', String(error));
    },
    onConverted: (revision, content, error = '') => {
      try { wasm.finish_json_conversion(revision, content, error); }
      finally { indicators.converting(false); }
    },
  });

  window.addEventListener('gpui-json5-paste-busy', (event) => indicators.indenting(event.detail));
  window.addEventListener('gpui-json5-history-busy', (event) => indicators.replaying(event.detail));
  window.addEventListener('gpui-json5-filename', ({ detail: name }) => {
    document.title = `${name} — JSON5 Editor`;
  });
  window.addEventListener('gpui-json5-open', () => fileInput.click());
  window.addEventListener('gpui-json5-revert', () => documents.revert());
  fileInput.addEventListener('change', () => {
    const file = fileInput.files?.[0];
    fileInput.value = '';
    if (file) documents.openFile(file);
  });

  window.addEventListener('gpui-json5-open-text', ({ detail }) => {
    // Graphics initialization can finish after run() returns. Read CSS again
    // when the window is ready in case the preference changed during startup.
    applyColorScheme(wasm);
    // The host's response replaces the startup example, using the normal worker
    // loader and its abort/progress UI. Later Open actions keep their behavior.
    const file = startupDocument;
    startupDocument = null;
    if (file?.kind === 'stream') {
      console.info(`[JSON5 startup] assets/host: ${(assetsReady - startup).toFixed(1)} ms; ` +
        `GPUI window: ${(performance.now() - assetsReady).toFixed(1)} ms`);
    }
    if (file?.kind === 'stream') documents.openStream(file);
    else if (file) documents.openFile(file);
    else documents.openText(detail.name, detail.contents);
  });
  window.addEventListener('gpui-json5-edit', ({ detail }) => documents.edit(detail));
  window.addEventListener('gpui-json5-save', (event) => {
    documents.save(event.detail.name, event.detail.formatting, event.detail.convert_to_json);
  });
  window.addEventListener('gpui-json5-copy', async ({ detail }) => {
    const { promise, resolve, reject } = Promise.withResolvers();
    pendingCopy = { resolve, reject };
    const copied = writePendingClipboard(promise, navigator.clipboard);
    documents.save('', detail.formatting, detail.convert_to_json);
    let failure = '';
    try { await copied; }
    catch (error) { failure = String(error?.message ?? error); }
    pendingCopy = null;
    wasm.finish_save('', failure);
  });
  window.addEventListener('gpui-json5-convert', () => {
    indicators.converting(true);
    documents.convertToJson();
  });
  window.addEventListener('gpui-json5-action', ({ detail }) => {
    documents.runAction(detail);
  });

  let canvasHovered = false;
  const resetCanvasHover = () => {
    canvasHovered = false;
  };
  const onPointerEnter = event => {
    if (event.target?.tagName === 'CANVAS') canvasHovered = true;
  };
  const onPointerLeave = event => {
    if (event.target?.tagName === 'CANVAS') canvasHovered = false;
  };
  const onPointerMove = event => {
    if (canvasHovered || event.pointerType === 'touch') return;
    const canvas = document.querySelector('canvas');
    if (!canvas || event.target !== canvas) return;
    const rect = canvas.getBoundingClientRect();
    if (event.clientX < rect.left || event.clientX > rect.right || event.clientY < rect.top || event.clientY > rect.bottom) return;
    canvas.dispatchEvent(new PointerEvent('pointerenter', {
      pointerId: event.pointerId,
      pointerType: event.pointerType,
      clientX: event.clientX,
      clientY: event.clientY,
    }));
  };
  const onDragOver = (event) => {
    if (event.dataTransfer?.types.includes('Files')) event.preventDefault();
  };
  const onDrop = (event) => {
    resetCanvasHover();
    const file = event.dataTransfer?.files?.[0];
    if (!file) return;
    event.preventDefault();
    documents.openFile(file);
  };
  window.addEventListener('blur', resetCanvasHover);
  window.addEventListener('pointerenter', onPointerEnter, { capture: true });
  window.addEventListener('pointerleave', onPointerLeave, { capture: true });
  window.addEventListener('pointermove', onPointerMove, { capture: true });
  window.addEventListener('dragover', onDragOver);
  window.addEventListener('drop', onDrop);

  const stopPreservingContextMenu = preserveNativeContextMenu(
    () => wasm.consume_custom_context_menu(),
  );
  const { dark, overridden, darkTheme, lightTheme } = readColorScheme();
  try {
    await wasm.run(dark, overridden, darkTheme, lightTheme, readCustomThemes(), fonts.inter, fonts.mono, fonts.interItalic,
      new URL(sbomUrl, window.location.href).href,
      new URL('./NOTICE', window.location.href).href);
  } catch (error) {
    stopPreservingContextMenu();
    throw error;
  }
  const stopThemeControls = installThemeControls(wasm);
  window.addEventListener('pagehide', event => {
    if (!event.persisted) {
      stopThemeControls();
      stopEditorShortcuts();
      window.removeEventListener('gpui-json5-search', onSearchRequested);
      stopPreservingHistoryMouseButtons();
      stopPreservingPaste();
      stopNativeCopy();
      stopPreservingContextMenu();
      window.removeEventListener('blur', resetCanvasHover);
      window.removeEventListener('pointerenter', onPointerEnter, { capture: true });
      window.removeEventListener('pointerleave', onPointerLeave, { capture: true });
      window.removeEventListener('pointermove', onPointerMove, { capture: true });
      window.removeEventListener('dragover', onDragOver);
      window.removeEventListener('drop', onDrop);
    }
  });
}

