import { loadFonts } from '../../editor/src/font-loader.js';
import asapSharpUrl from '../../assets/fonts/AsapSharp.woff2?url';
import { readColorScheme, readCustomThemes } from '../../editor/src/color-scheme.js';
import { applyColorScheme, installThemeControls } from '../../editor/src/theme-controls.js';
import sbomUrl from '../../assets/sbom.json?url';
import {
  installEditorShortcuts, preserveHistoryMouseButtons, preserveNativeContextMenu, preserveNativePaste,
} from '../../editor/src/browser-shortcuts.js';
import { installNativeCopy } from '../../editor/src/clipboard.js';
import { DocumentClient } from '../../editor/src/document-client.js';
import '../../editor/src/editor-shell.css';
import { extractBinaryFile, isHtmlResponse, prepareRequestBody } from './transport.js';
import {
  STORE_ARCHIVE, STORE_HISTORY, STORE_META, SYNC_CHANNEL_NAME, createRequestDatabase,
  formatStorageError,
} from './request-db.js';
import {
  archiveRequest, clearArchive, listArchivedRequestsFromEntries, readArchive,
  readArchivedPreviewFromEntries, readArchivedRequest, removeArchivedRequest,
  requestPreview, restoreBinaryFile, serializeBinaryFile, sortArchiveEntries,
} from './request-archive.js';
import {
  ACTIVE_WINDOW_REFRESH_MS, META_DEFAULTS_KEY, META_TAGS_KEY,
  clearOrphanedCloseTokens, clearSharedHistory, closeSharedHistoryTab,
  deleteOpenTabsSnapshotIfInactive, historyEntryId, historyRequestPreview, incompletePartsList,
  inferIncompleteParts, isClosedTab, isWindowActive, isWindowLockHeld, markSharedHistoryCloseFailed,
  markWindowActive, markWindowInactive, patchSharedHistoryEntryWithRevision, pickUnusedTabId,
  pruneClosedTabs, pruneInactiveOpenTabs, pruneSharedHistory, readActiveWindowIds,
  readMetaValue, readOpenTabsSnapshot, readSharedHistory, reconcileLiveTabUuids,
  reconcileRestoredTabUuids, reclaimWindowHistory, recoverPendingCloseTab,
  releaseWindowHistory, removeSharedHistory, setWindowLocks, syncSharedRunHistory,
  tabRestoredIncompleteParts, transferOrRemoveRestoredHistory,
  upsertSharedRunHistory, visibleSharedHistory, windowLockName, writeMetaValue,
  writeOpenTabsSnapshot,
} from './request-history.js';
import {
  INCOMPLETE_BODY_HISTORY_ERROR, classifyHistoryReopen, commitImportToDatabase,
  computeCollectionFingerprints, computeImportPreview, createIncompleteBodyTracker,
  createPendingImportController, createTransferLockCoordinator, ensurePendingJsonBody,
  exportEntriesToPayload, exportFileName, findAffectedCloseFailure, parseImportPayload,
  prepareClosedHistoryForSearch, resolveArchiveBody, resolvePendingClosePatch,
  resolveSearchTabSnapshot, selectSearchSnapshotForExport, selectSearchSnapshotItem,
} from './request-transfer.js';
import { createClipboardMonitor } from './clipboard-monitor.js';
import init, {
  add_found_archive, add_found_themes, advance_body_preparation, apply_syntax, begin_response, binary_drop_tab, binary_paste_tab,
  body_preparation_progress, cancel_body_preparation, consume_custom_context_menu, finish_archive,
  finish_saved_request_delete, finish_saved_request_restore, open_archived_request,
  open_history_request, finish_body_action, finish_export, finish_import, finish_prepared_body_action,
  finish_request_error,
  finish_request_search, finish_theme_search, handle_editor_shortcut, import_curl, import_theme, install_body,
  install_non_json_response, looks_like_curl, mark_request_run, open_import_dialog,
  paste_request_cookies, prepare_body, prepare_body_bytes, restore_open_tabs, run, save_open_tabs,
  selected_response_text, set_binary_drag_over, set_binary_file, set_clipboard_curl,
  set_color_scheme, set_custom_themes, set_request_loading, set_tab_uuid, set_transfer_busy, sync_shared_storage,
  take_pending_body_action,
} from './wasm/gpui_http_client_web.js';

const THEME_HOST = {
  add_found_archive, add_found_themes, finish_theme_search, import_theme, set_color_scheme, set_custom_themes,
};

function downloadName({ headers, url }) {
  const disposition = headers.find(([name]) => name.toLowerCase() === 'content-disposition')?.[1] ?? '';
  const encoded = /(?:^|;)\s*filename\*\s*=\s*UTF-8'[^']*'([^;]+)/i.exec(disposition)?.[1];
  const name = /(?:^|;)\s*filename\s*=\s*(?:"([^"]+)"|([^;]+))/i.exec(disposition);
  try { if (encoded) return decodeURIComponent(encoded.trim()); } catch { /* Try the plain name. */ }
  if (name) return (name[1] ?? name[2]).trim();
  const path = new URL(url).pathname.split('/').pop();
  try { return decodeURIComponent(path) || 'response.bin'; } catch { return path || 'response.bin'; }
}

function downloadFile(name, body) {
  const url = URL.createObjectURL(body);
  const link = document.createElement('a');
  link.href = url;
  link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

const jsonBlob = text => new Blob([text], { type: 'application/json;charset=utf-8' });

// Runs tasks one after another; a failed task does not block the next one.
function createSerialQueue() {
  let tail = Promise.resolve();
  const enqueue = fn => {
    const next = tail.then(fn, fn);
    tail = next.catch(() => {});
    return next;
  };
  return Object.assign(enqueue, { idle: () => tail });
}

function openBlobInNewTab(url) {
  const link = document.createElement('a');
  link.href = url;
  link.target = '_blank';
  link.rel = 'noopener noreferrer';
  link.hidden = true;
  document.body.append(link);
  link.click();
  link.remove();
}

function createTabDocuments(
  tab,
  transport,
  rememberTabs,
  onRun,
  onArchive,
  onStorageChange = () => {},
) {
  let disposed = false;
  let closing = false;
  let failedCloseReadError;
  const markClosing = () => {
    closing = true;
  };
  let responseDownload;
  let responseHtml;
  let responseHtmlUrl;
  let pendingRestore;
  let sourceBody;
  let originalRequestBody;
  let pendingRequestBody;
  let requestReadToken = 0;
  const incompleteBody = createIncompleteBodyTracker(() => {
    if (rememberTabs && !disposed) onStorageChange();
  });
  const markBodyIncomplete = (parts = { json: true }) => incompleteBody.markIncomplete(parts);
  const restoredIncompleteParts = () => incompleteBody.parts();
  const hasRestoredIncompleteBody = (bodyFormat = null) => incompleteBody.isIncomplete(bodyFormat);
  const clearRestoredJsonIncompleteBody = (notify = false) => incompleteBody.clearJson(notify);
  const clearRestoredBinaryIncompleteBody = (notify = false) => incompleteBody.clearBinary(notify);
  const finish = (response, action, error = '') =>
    finish_body_action(tab, response, action, 0, '', String(error));
  const bodyEditor = (response, metadata) => ({
    prepare_json5_file: (id, view) => prepare_body(tab, response, id, view),
    prepare_json5_file_bytes: (id, viewBytes) => prepare_body_bytes(tab, response, id, viewBytes),
    advance_json5_file_preparation: id => advance_body_preparation(tab, response, id),
    json5_file_preparation_progress: id => body_preparation_progress(tab, response, id),
    cancel_json5_file_preparation: id => cancel_body_preparation(tab, response, id),
    open_prepared_json5_file: (_name, _view, highlights, folds, brackets, diagnostics) => {
      const installed = install_body(tab, response, metadata(), highlights, folds, brackets, diagnostics);
      if (installed && response) responseDownload = undefined;
      if (!response) {
        if (installed) {
          originalRequestBody = pendingRequestBody ?? originalRequestBody;
          sourceBody = originalRequestBody;
          pendingRequestBody = undefined;
          incompleteBody.finishLoad(true);
          if (pendingRestore) {
            pendingRestore.resolve();
            pendingRestore = undefined;
          }
        } else {
          // DocumentClient reports the failed install next; rejectRequestBody settles the pending body.
          incompleteBody.finishLoad(false);
        }
      }
      return installed;
    },
    apply_syntax_result: (revision, highlights, folds, brackets, diagnostics) => {
      if (!response) apply_syntax(tab, revision, highlights, folds, brackets, diagnostics);
    },
  });
  const pendingBodies = [];
  const rejectRequestBody = error => {
    // Load failures abort the load before reporting, so a load still pending means the installed
    // document failed: its saves were already rejected, and the load stays tracked until it settles.
    if (requestDocuments.pendingLoad) {
      if (pendingBodies.length === 0) finish(false, 'open', error?.message ?? error);
      for (const pending of pendingBodies.splice(0)) pending.reject(error);
      return;
    }
    // Before any document installs, the editor is empty: keep the failed body so the next
    // workspace save does not overwrite the stored request with ''.
    if (pendingRequestBody !== undefined && !requestDocuments.active) sourceBody = pendingRequestBody;
    pendingRequestBody = undefined;
    incompleteBody.failLoad();
    if (pendingRestore) {
      pendingRestore.reject(error);
      pendingRestore = undefined;
      return;
    }
    if (pendingBodies.length === 0) {
      finish(false, 'open', error?.message ?? error);
      return;
    }
    for (const pending of pendingBodies.splice(0)) pending.reject(error);
  };
  const requestDocuments = new DocumentClient(bodyEditor(false, () => ''), (_name, body) => {
    pendingBodies.shift()?.resolve(body);
  }, rejectRequestBody, {
    onLoading: load => set_request_loading(tab, !!load),
    onSaveError: error => pendingBodies.shift()?.reject(error),
    onActionDone: result => {
      if (!result.error && !result.cancelled && result.changed) {
        clearRestoredJsonIncompleteBody(true);
      }
      finish_prepared_body_action(
        tab,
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
    onConverted: (revision, content, error = '') => {
      if (!error) clearRestoredJsonIncompleteBody(true);
      finish_body_action(tab, false, 'convert', revision, content, error);
    },
  });
  const readJsonBody = (convertToJson = false, minimizeJson = false) => new Promise((resolve, reject) => {
    const formatting = minimizeJson ? (convertToJson ? 'minimize' : 'minimize-json') : 'keep';
    pendingBodies.push({ resolve, reject });
    requestDocuments.save('HTTP request', formatting, convertToJson);
  });
  const stageRequestBody = body => { sourceBody = body; };
  const loadRequest = (body, name = 'request.json5', { clearIncomplete = true, revert = false } = {}) => {
    if (disposed) return;
    pendingRequestBody = body;
    incompleteBody.beginLoad({ clearIncomplete, revert });
    try { requestDocuments.openText(name, body); }
    catch (error) {
      requestDocuments.abortOpen();
      set_request_loading(tab, false);
      rejectRequestBody(error);
    }
  };
  const loadArchivedJson = body => new Promise((resolve, reject) => {
    pendingRestore = { resolve, reject };
    loadRequest(body, 'request.json5', { clearIncomplete: false });
  });
  const queueEdit = payload => {
    requestReadToken += 1;
    pendingRequestBody = undefined;
    sourceBody = undefined;
    clearRestoredJsonIncompleteBody(true);
    requestDocuments.edit(JSON.parse(payload));
  };
  let responseMetadata;
  const clearResponseHtml = () => {
    responseHtml = undefined;
    if (responseHtmlUrl) {
      URL.revokeObjectURL(responseHtmlUrl);
      responseHtmlUrl = undefined;
    }
  };
  const reportResponseError = error => {
    if (disposed) return;
    clearResponseHtml();
    responseMetadata = undefined;
    finish_request_error(tab, error?.message ?? String(error), JSON.stringify(error?.timeline ?? []));
  };
  const responseDocuments = new DocumentClient(
    bodyEditor(true, () => responseMetadata),
    (name, body) => downloadFile(name, jsonBlob(body)),
    reportResponseError,
    { onSaveError: error => finish(true, 'download', error) },
  );
  const openResponse = ({ body, ...metadata }) => {
    if (disposed) return;
    clearResponseHtml();
    const empty = metadata.bytes === 0;
    if (empty || metadata.format === 'binary' || metadata.format === 'text') {
      const download = !empty && metadata.format === 'binary' ? { body, name: downloadName(metadata) } : undefined;
      if (!install_non_json_response(tab, JSON.stringify(metadata), empty || download ? '' : body)) {
        throw new Error('Could not install the response');
      }
      responseDownload = download;
      if (!empty && metadata.format === 'text' && isHtmlResponse(metadata.headers)) {
        responseHtml = body;
      }
      return;
    }
    begin_response(tab);
    responseMetadata = JSON.stringify(metadata);
    try {
      responseDocuments.openText('response.json', body);
    } catch (error) {
      responseDocuments.abortOpen();
      throw error;
    }
  };
  const downloadResponse = () => {
    if (responseDownload) downloadFile(responseDownload.name, responseDownload.body);
  };
  const openHtmlResponse = () => {
    if (disposed || typeof responseHtml !== 'string') return;
    if (!responseHtmlUrl) {
      responseHtmlUrl = URL.createObjectURL(
        new Blob([responseHtml], { type: 'text/html;charset=utf-8' }),
      );
    }
    openBlobInNewTab(responseHtmlUrl);
  };
  const bodyAction = async (response, action) => {
    const documents = response ? responseDocuments : requestDocuments;
    try {
      switch (action) {
        case 'revert':
          if (!response && originalRequestBody !== undefined) {
            loadRequest(originalRequestBody, requestDocuments.originalDocument.name, { revert: true });
          }
          break;
        case 'convert':
          if (!response) requestDocuments.convertToJson();
          break;
        case 'run_action':
          if (!response) {
            const request = take_pending_body_action(tab);
            if (request) requestDocuments.runAction(request);
          }
          break;
        case 'cancel_action':
          if (!response) requestDocuments.cancelAction();
          break;
        case 'download': {
          const name = documents.originalDocument?.name ?? (response ? 'response.json' : 'request.json5');
          if (response) documents.save(name, 'keep');
          else downloadFile(name, jsonBlob(await readJsonBody()));
          break;
        }
      }
    } catch (error) {
      finish(response, action, error?.message ?? error);
    }
  };
  let pendingRequestRead;
  const openRequestFile = async file => {
    failedCloseReadError = undefined;
    const token = ++requestReadToken;
    const reading = (async () => {
      let text;
      try {
        text = await file.text();
      } catch (error) {
        if (token !== requestReadToken) return undefined;
        if (disposed || closing) failedCloseReadError = error;
        throw error;
      }
      if (token !== requestReadToken) return undefined;
      if (disposed) {
        pendingRequestBody = undefined;
        sourceBody = text;
      } else {
        loadRequest(text, file.name);
      }
      return text;
    })();
    pendingRequestRead = reading;
    if (rememberTabs && !disposed) onStorageChange();
    try {
      await reading;
    } catch (error) {
      if (token === requestReadToken) finish(false, 'open', error?.message ?? error);
    } finally {
      if (pendingRequestRead === reading) pendingRequestRead = undefined;
      if (rememberTabs && !disposed) onStorageChange();
    }
  };
  let binaryFile;
  let savedAttachment;
  let pendingAttachment;
  const setBinaryFile = (file, encoded) => {
    clearRestoredBinaryIncompleteBody(false);
    binaryFile = file;
    savedAttachment = encoded;
    pendingAttachment = undefined;
    set_binary_file(tab, file.name, file.size);
    if (!rememberTabs || encoded) return;
    onStorageChange();
    const encoding = serializeBinaryFile(file).then(attachment => {
      if (binaryFile === file) {
        savedAttachment = attachment;
        if (!disposed) onStorageChange();
      }
      return attachment;
    }, error => {
      console.warn('Could not remember request attachment:', error);
      return undefined;
    }).finally(() => {
      if (pendingAttachment === encoding) pendingAttachment = undefined;
    });
    pendingAttachment = encoding;
  };
  const clearBinaryFile = () => {
    clearRestoredBinaryIncompleteBody(false);
    binaryFile = undefined;
    savedAttachment = undefined;
    pendingAttachment = undefined;
    if (rememberTabs && !disposed) onStorageChange();
  };
  const copyRequestTo = async (destination, editorBody) => {
    const incompleteParts = incompleteBody.parts();
    const draft = jsonBodyForStorage(editorBody);
    destination.stageRequestBody(draft);
    if (binaryFile) destination.setBinaryFile(binaryFile, savedAttachment);
    const body = sourceBody === undefined && requestDocuments.active
      ? await readJsonBody().catch(() => draft)
      : draft;
    if (incompleteParts.json || incompleteParts.binary) {
      destination.markBodyIncomplete(incompleteParts);
    }
    destination.loadRequest(body, 'request.json5', { clearIncomplete: !incompleteParts.json });
  };
  const send = (payload, text) => {
    const { convert_json_on_send, minimize_json_on_send, ...request } = JSON.parse(payload);
    let permissionCheck;
    try {
      const pending = transport.prepareSend?.(request);
      permissionCheck = pending ? Promise.resolve(pending) : undefined;
      permissionCheck?.catch(() => {});
    } catch (error) {
      permissionCheck = Promise.reject(error);
      permissionCheck.catch(() => {});
    }
    void Promise.resolve().then(async () => {
      if (disposed) return;
      await permissionCheck;
      if (disposed) return;
      const body = request.body_format === 'json'
        ? await readJsonBody(convert_json_on_send === true, minimize_json_on_send === true)
        : prepareRequestBody(request.body_format, text, binaryFile);
      if (disposed) return;
      onRun();
      return transport.send({ ...request, body });
    })
      .then(response => { if (response && !disposed) openResponse(response); })
      .catch(reportResponseError);
  };
  const archive = async (payload, text, replaceId, expectedRevision) => {
    const request = JSON.parse(payload);
    const body = await resolveArchiveBody(request, text, {
      hasRestoredIncompleteBody,
      hasPendingRequestRead,
      hasBinaryFile,
      ensureJsonBody,
      ensureJsonBodySnapshot,
      readJsonBody,
      ensureAttachment,
    });
    return onArchive({ ...request, body }, replaceId, expectedRevision);
  };
  const dispose = () => {
    disposed = true;
    clearResponseHtml();
    for (const pending of pendingBodies.splice(0)) pending.reject(new Error('Request tab closed'));
    pendingRestore?.reject(new Error('Request tab closed'));
    pendingRestore = undefined;
    for (const documents of [requestDocuments, responseDocuments]) {
      documents.cancelAction();
      documents.abortOpen();
      documents.worker?.terminate();
      documents.actionWorker?.terminate();
    }
  };
  const jsonBodyForStorage = editorBody => pendingRequestBody ?? sourceBody ?? editorBody ?? '';
  const hasPendingRequestRead = () => Boolean(pendingRequestRead);
  const ensureJsonBody = editorBody => ensurePendingJsonBody(
    () => pendingRequestRead,
    () => jsonBodyForStorage(editorBody),
    () => failedCloseReadError,
  );
  // Reads the body and its incomplete flag in the same tick so a concurrent Revert cannot split them.
  const ensureJsonBodySnapshot = editorBody => ensurePendingJsonBody(
    () => pendingRequestRead,
    () => ({ body: jsonBodyForStorage(editorBody), incomplete: incompleteBody.isIncomplete('json') }),
    () => failedCloseReadError,
  );
  const attachment = () => savedAttachment;
  const hasBinaryFile = () => Boolean(binaryFile);
  const hasUnencodedBinaryFile = () => Boolean(binaryFile && !savedAttachment);
  const incompleteBodyParts = () => ({
    json: incompleteBody.isIncomplete('json') || hasPendingRequestRead(),
    binary: incompleteBody.isIncomplete('binary') || hasUnencodedBinaryFile(),
  });
  const hasIncompleteBody = (bodyFormat = null) => {
    const parts = incompleteBodyParts();
    if (bodyFormat === 'json') return parts.json;
    if (bodyFormat === 'binary') return parts.binary;
    // Text and form bodies are complete. A JSON document or attachment of another format that is
    // still pending (or failed to encode) is recorded in incomplete_parts instead.
    if (bodyFormat) return false;
    return parts.json || parts.binary;
  };
  // Encodes the selected file, retrying once when a background encode failed.
  const ensureAttachment = async () => {
    for (;;) {
      const file = binaryFile;
      if (!file) return undefined;
      if (savedAttachment) return savedAttachment;
      let encoded = await (pendingAttachment ?? serializeBinaryFile(file));
      if (binaryFile !== file) continue;
      if (!encoded) {
        encoded = await serializeBinaryFile(file);
        if (binaryFile !== file) continue;
      }
      if (rememberTabs && encoded) {
        savedAttachment = encoded;
        if (!disposed) onStorageChange();
      }
      return encoded;
    }
  };
  return {
    loadRequest, loadArchivedJson, stageRequestBody, copyRequestTo, queueEdit, openResponse,
    reportResponseError, send, archive, setBinaryFile, clearBinaryFile, downloadResponse,
    openHtmlResponse, bodyAction, openRequestFile, dispose, markClosing, jsonBodyForStorage,
    markBodyIncomplete, restoredIncompleteParts, hasRestoredIncompleteBody, hasPendingRequestRead,
    ensureJsonBody, ensureJsonBodySnapshot, attachment, hasBinaryFile, hasUnencodedBinaryFile,
    incompleteBodyParts, hasIncompleteBody, ensureAttachment,
  };
}

const windowIdKey = 'json5-http-client.window-id.v1';
const ALL_COLLECTIONS = ['history', 'archive', 'defaults', 'tags'];

export function reportHttpClientError(error) {
  console.error('HTTP client:', error);
  const output = document.createElement('div');
  output.id = 'error';
  output.setAttribute('role', 'alert');
  output.textContent = error?.message ?? String(error);
  output.style.display = 'grid';
  document.body.append(output);
}

async function loadTitleFont() {
  const response = await fetch(asapSharpUrl);
  if (!response.ok) throw new Error(`Failed to load Asap Sharp font (HTTP ${response.status})`);
  const bytes = new Uint8Array(await response.arrayBuffer());
  const face = await new FontFace('Asap Sharp', bytes, {
    style: 'italic',
    weight: '700',
    stretch: '75%',
    display: 'swap',
  }).load();
  document.fonts.add(face);
  return bytes;
}

export async function startHttpClient({
  transport,
  initial = null,
  rememberTabs = true,
  idbFactory = globalThis.indexedDB,
  windowSessionStorage = globalThis.sessionStorage,
} = {}) {
  const stopHistory = preserveHistoryMouseButtons();
  const stopPreservingPaste = preserveNativePaste();
  const stopNativeCopy = installNativeCopy();
  const db = createRequestDatabase({ idbFactory });
  const [{ inter, mono, interItalic }, asapSharp] = await Promise.all([
    loadFonts(),
    loadTitleFont(),
    init(),
  ]);

  const tabs = new Map();
  const closedTabs = new Set();
  const openTabIds = () => new Set(Array.from(tabs.keys()).filter(id => !closedTabs.has(id)));
  let previousWindowId = null;
  let previousWindowActive = false;
  try {
    previousWindowId = windowSessionStorage?.getItem?.(windowIdKey) ?? null;
  } catch {
    // Session storage may be unavailable; treat as a fresh window.
  }
  const windowId = crypto.randomUUID();
  // Hold this window's lock for the page's lifetime: other windows treat it as open while held.
  const locks = globalThis.navigator?.locks;
  setWindowLocks(locks);
  let releaseWindowLock = () => {};
  if (typeof locks?.request === 'function') {
    locks.request(windowLockName(windowId), () => new Promise(resolve => { releaseWindowLock = resolve; }))
      .catch(error => console.warn('Could not hold the window lock:', error));
  }
  const rememberWindowId = () => {
    try {
      windowSessionStorage?.setItem?.(windowIdKey, windowId);
    } catch (error) {
      console.warn('Could not remember window identity:', error);
    }
  };

  let dbOpenError = null;
  let historyCache = [];
  let historyCacheError = null;
  let archiveCache = [];
  let archiveCacheError = null;
  let restoredOpenTabsSnapshot = null;
  let requestDefaults = '';
  let requestTags = '';
  let workspaceReady = false;
  let retention;
  let saveQueued = false;
  let pageClosing = false;
  let activeWindowTimer;
  let syncChannel = null;
  let remoteTransferBusy = null;
  let activeImportLockCount = 0;

  const onBeforeUnload = event => {
    event.preventDefault();
    event.returnValue = 'Closing this tab may cancel or interrupt the import.';
  };
  const acquireImportUnloadGuard = () => {
    activeImportLockCount += 1;
    if (activeImportLockCount === 1) {
      window.addEventListener('beforeunload', onBeforeUnload);
    }
  };
  const releaseImportUnloadGuard = () => {
    if (activeImportLockCount <= 0) return;
    activeImportLockCount -= 1;
    if (activeImportLockCount === 0) {
      window.removeEventListener('beforeunload', onBeforeUnload);
    }
  };

  const parseRetentionFromDefaults = raw => {
    if (!raw) return null;
    try {
      const next = JSON.parse(raw)?.history;
      if (
        next
        && (next.mode === 'days' || next.mode === 'entries')
        && Number.isInteger(next[next.mode])
        && next[next.mode] >= 0
      ) {
        return next;
      }
    } catch {
      // Ignore malformed settings payload.
    }
    return null;
  };
  const currentRetention = () => retention;

  const broadcastSync = (collections = ALL_COLLECTIONS) => {
    try {
      syncChannel?.postMessage({ type: 'sync', sender: windowId, collections });
    } catch {
      // Best-effort cross-window notification only.
    }
  };

  // Reloads a cached collection, remembering a read failure so the UI reports it instead of stale data.
  const cacheRefresher = (read, store, label) => async ({ throwOnError = false } = {}) => {
    try {
      const entries = await read(db);
      store(entries, null);
      dbOpenError = null;
      return entries;
    } catch (error) {
      store(undefined, error);
      console.warn(`Could not read ${label}:`, error);
      if (throwOnError) throw error;
      return null;
    }
  };
  // Windows with a live heartbeat, refreshed with the history: their open tabs' rows survive a clear.
  let liveWindowIds = new Set();
  const refreshHistoryCache = cacheRefresher(async database => {
    const [entries, windowIds] = await Promise.all([
      readSharedHistory(database),
      readActiveWindowIds(database).catch(() => liveWindowIds),
    ]);
    liveWindowIds = windowIds;
    return entries;
  }, (entries, error) => {
    if (entries) historyCache = entries;
    historyCacheError = error;
  }, 'request history');
  const refreshArchiveCache = cacheRefresher(readArchive, (entries, error) => {
    if (entries) archiveCache = entries;
    archiveCacheError = error;
  }, 'archived requests');

  const probeWindowAlive = targetWindowId => new Promise(resolve => {
    if (!targetWindowId || typeof BroadcastChannel !== 'function') {
      resolve(null);
      return;
    }
    let channel;
    let settled = false;
    const finishProbe = result => {
      if (settled) return;
      settled = true;
      try {
        channel?.close();
      } catch {
        // Ignore close errors.
      }
      resolve(result);
    };
    try {
      channel = new BroadcastChannel(SYNC_CHANNEL_NAME);
      channel.onmessage = ({ data }) => {
        if (data?.type === 'pong-window' && data.target === targetWindowId) {
          finishProbe(true);
        }
      };
      channel.postMessage({ type: 'ping-window', target: targetWindowId });
      setTimeout(() => finishProbe(null), 40);
    } catch {
      finishProbe(null);
    }
  });

  // Hydrate initial IndexedDB state before calling Rust `run(...)`.
  try {
    await db.ensureOpen();
  } catch (error) {
    dbOpenError = error;
    historyCacheError = error;
    archiveCacheError = error;
    console.warn('Could not open IndexedDB storage:', error);
  }

  if (!dbOpenError) {
    if (rememberTabs && previousWindowId) {
      // A reload or a crash leaves the previous lock free; a duplicated browser tab still holds it.
      const lockHeld = await isWindowLockHeld(previousWindowId);
      const liveProbe = lockHeld ?? await probeWindowAlive(previousWindowId);
      if (liveProbe !== null) {
        previousWindowActive = liveProbe;
      } else {
        try {
          previousWindowActive = await isWindowActive(db, previousWindowId);
        } catch {
          previousWindowActive = false;
        }
      }
    }
    let openTabsReadFailed = false;
    const [rawDefaults, rawTags, loadedOpenTabs] = await Promise.all([
      readMetaValue(db, META_DEFAULTS_KEY).catch(error => {
        console.warn('Could not read request defaults:', error);
        return '';
      }),
      readMetaValue(db, META_TAGS_KEY).catch(error => {
        console.warn('Could not read request tags:', error);
        return '';
      }),
      rememberTabs
        ? readOpenTabsSnapshot(db, previousWindowId ?? windowId).catch(error => {
          openTabsReadFailed = true;
          console.warn('Could not read saved open tabs:', error);
          return null;
        })
        : Promise.resolve(null),
      refreshHistoryCache(),
      refreshArchiveCache(),
    ]);
    requestDefaults = rawDefaults;
    requestTags = rawTags;
    restoredOpenTabsSnapshot = loadedOpenTabs;
    if (!openTabsReadFailed || !previousWindowId) rememberWindowId();
    const parsedRetention = parseRetentionFromDefaults(requestDefaults);
    if (parsedRetention) retention = parsedRetention;
    await markWindowActive(db, windowId).catch(error => {
      console.warn('Could not register active window:', error);
    });
  }

  const refreshActiveWindow = () => {
    // A save that finishes after pagehide must not revive the heartbeat of a closing page.
    if (pageClosing) return;
    void markWindowActive(db, windowId).catch(error => {
      console.warn('Could not register active window:', error);
    });
  };
  const stopActiveWindowRefresh = () => {
    if (activeWindowTimer === undefined) return;
    clearInterval(activeWindowTimer);
    activeWindowTimer = undefined;
  };
  const startActiveWindowRefresh = () => {
    stopActiveWindowRefresh();
    activeWindowTimer = setInterval(refreshActiveWindow, ACTIVE_WINDOW_REFRESH_MS);
  };
  startActiveWindowRefresh();

  const fillTabSnapshot = tab => {
    const documents = tabs.get(tab.id);
    tab.json_body = documents?.jsonBodyForStorage(tab.json_body) ?? tab.json_body ?? '';
    tab.attachment = documents?.attachment();
    const parts = documents ? incompletePartsList(documents.incompleteBodyParts()) : [];
    if (parts.length > 0) tab.incomplete_parts = parts;
    else delete tab.incomplete_parts;
    if (documents?.hasIncompleteBody(tab.request?.body_format)) {
      tab.incomplete_body = true;
    } else {
      delete tab.incomplete_body;
    }
    return tab;
  };
  const fillTabSnapshotForSearch = async tab => resolveSearchTabSnapshot(
    fillTabSnapshot(tab),
    tabs.get(tab.id),
  );

  const enqueueWorkspaceTask = createSerialQueue();
  const enqueueRunHistoryTask = createSerialQueue();

  const reconcileActiveOpenTabUuids = (openTabs, sharedEntries) => {
    if (!Array.isArray(openTabs) || openTabs.length === 0) return [];
    const changes = reconcileLiveTabUuids(openTabs, sharedEntries, windowId);
    if (changes.length > 0) {
      for (const { id, uuid } of changes) set_tab_uuid(id, uuid);
      scheduleWorkspaceSave();
    }
    return changes;
  };

  const syncOpenTabUuidsFromStorage = (refreshUi = false) => {
    if (!workspaceReady || historyCacheError || dbOpenError) return;
    try {
      const raw = save_open_tabs();
      if (!raw) return;
      const changes = reconcileActiveOpenTabUuids(JSON.parse(raw).tabs ?? [], historyCache);
      if (refreshUi && changes.length > 0) sync_shared_storage();
    } catch (error) {
      console.warn('Could not synchronize open tab IDs:', error);
    }
  };

  const handleSyncMessage = async data => {
    if (!data || typeof data !== 'object') return;
    if (data.type === 'transfer-state') {
      transferLock.handleBroadcastMessage(data);
      return;
    }
    if (data.type === 'ping-window' && data.target === windowId) {
      try {
        syncChannel?.postMessage({ type: 'pong-window', target: windowId });
      } catch {
        // Ignore reply failure.
      }
      return;
    }
    if (data.type !== 'sync' || data.sender === windowId || !workspaceReady) return;
    await reloadCollectionsFromDatabase(
      Array.isArray(data.collections) ? data.collections : ALL_COLLECTIONS,
      { syncOpenTabs: true, notifyUi: true },
    );
  };

  async function reloadCollectionsFromDatabase(
    collections = ALL_COLLECTIONS,
    { syncOpenTabs = false, notifyUi = false } = {},
  ) {
    const selected = new Set(collections);
    const updates = [];
    if (selected.has('defaults')) {
      updates.push(
        readMetaValue(db, META_DEFAULTS_KEY).then(raw => {
          requestDefaults = raw;
          const next = parseRetentionFromDefaults(raw);
          if (next) retention = next;
        }).catch(() => {}),
      );
    }
    if (selected.has('tags')) {
      updates.push(
        readMetaValue(db, META_TAGS_KEY).then(raw => {
          requestTags = raw;
        }).catch(() => {}),
      );
    }
    if (selected.has('history')) {
      updates.push(refreshHistoryCache());
    }
    if (selected.has('archive')) {
      updates.push(refreshArchiveCache());
    }
    await Promise.all(updates);
    if (syncOpenTabs && selected.has('history') && !historyCacheError) {
      syncOpenTabUuidsFromStorage(false);
    }
    if (notifyUi && workspaceReady && !pageClosing) {
      sync_shared_storage();
    }
  }

  const transferLock = createTransferLockCoordinator({
    locks: globalThis.navigator?.locks ?? null,
    windowId,
    postMessage: payload => {
      try {
        syncChannel?.postMessage(payload);
      } catch {
        // Best-effort cross-window notification only.
      }
    },
    onRemoteBusyChange: nextKind => {
      remoteTransferBusy = nextKind;
      if (workspaceReady) {
        try {
          set_transfer_busy(nextKind ?? '');
        } catch (error) {
          console.warn('Could not update transfer overlay:', error);
        }
      }
      if (nextKind === null && workspaceReady && !pageClosing) {
        void reloadCollectionsFromDatabase(ALL_COLLECTIONS, { syncOpenTabs: true, notifyUi: true });
      }
    },
  });

  const startSyncChannel = () => {
    if (syncChannel || typeof BroadcastChannel !== 'function') return;
    try {
      syncChannel = new BroadcastChannel(SYNC_CHANNEL_NAME);
      syncChannel.onmessage = ({ data }) => {
        void handleSyncMessage(data);
      };
    } catch {
      syncChannel = null;
    }
  };
  const closeSyncChannel = () => {
    if (!syncChannel) return;
    try {
      syncChannel.close();
    } catch {
      // Ignore close errors.
    }
    syncChannel = null;
  };
  startSyncChannel();
  await transferLock.syncRemoteState();

  const onWindowResume = () => {
    refreshActiveWindow();
    void transferLock.syncRemoteState();
    void reloadCollectionsFromDatabase(['history', 'archive'], { syncOpenTabs: true, notifyUi: true });
  };

  const recordRunTabInHistory = tab => {
    if (!rememberTabs || !workspaceReady) return;
    void enqueueRunHistoryTask(async () => {
      if (!workspaceReady || closedTabs.has(tab)) return;
      try {
        const raw = save_open_tabs();
        if (!raw) return;
        const session = JSON.parse(raw);
        const snapshot = session.tabs.find(entry => entry.id === tab);
        if (!snapshot) return;
        const stored = await upsertSharedRunHistory(db, fillTabSnapshot(snapshot), windowId, currentRetention());
        historyCache = stored.retained;
        historyCacheError = null;
        if (stored.entryId && stored.entryId !== snapshot.uuid) {
          set_tab_uuid(tab, stored.entryId);
        }
        broadcastSync(['history']);
      } catch (error) {
        console.warn('Could not save run request to history:', error);
      }
    });
  };

  const documentsFor = tab => {
    if (!tabs.has(tab)) {
      tabs.set(
        tab,
        createTabDocuments(
          tab,
          transport,
          rememberTabs,
          () => {
            mark_request_run(tab);
            recordRunTabInHistory(tab);
            scheduleWorkspaceSave();
          },
          async (request, replaceId, expectedRevision) => {
            const saved = await archiveRequest(db, request, replaceId, expectedRevision);
            archiveCache = saved.entries;
            archiveCacheError = null;
            broadcastSync(['archive']);
            return saved.id;
          },
          scheduleWorkspaceSave,
        ),
      );
    }
    return tabs.get(tab);
  };

  const loadRequest = (tab, body) => queueMicrotask(() => {
    if (closedTabs.has(tab)) return;
    documentsFor(tab).loadRequest(body);
    scheduleWorkspaceSave();
  });
  const duplicateTab = (source, destination, editorBody) => queueMicrotask(() => {
    if (closedTabs.has(destination)) return;
    const target = documentsFor(destination);
    const original = tabs.get(source);
    if (original) void original.copyRequestTo(target, editorBody);
    else target.loadRequest(editorBody);
  });
  const queueEdit = (tab, payload) => documentsFor(tab).queueEdit(payload);
  const send = (tab, payload, text) => documentsFor(tab).send(payload, text);
  const downloadResponse = tab => documentsFor(tab).downloadResponse();

  const pendingCloseUpdates = new Map();
  const failedCloseUpdates = new Map();
  const uncommittedCloseEntries = new Map();
  const clearFailedCloseUpdate = (id, closeToken = null) => {
    const key = String(id);
    const existing = failedCloseUpdates.get(key);
    if (existing && (closeToken == null || existing.closeToken === closeToken)) {
      failedCloseUpdates.delete(key);
    }
  };

  const closeTab = (tab, snapshot) => {
    closedTabs.add(tab);
    if (rememberTabs && snapshot) {
      const documents = tabs.get(tab);
      documents?.markClosing();
      const restoredParts = documents?.restoredIncompleteParts() ?? { json: false, binary: false };
      const parsed = fillTabSnapshot(JSON.parse(snapshot));
      const bodyFormat = parsed.request?.body_format;
      delete parsed.incomplete_body;
      delete parsed.incomplete_parts;
      const uuid = parsed.uuid ?? parsed.history_id ?? crypto.randomUUID();
      const needsJson = documents?.hasPendingRequestRead() === true;
      const needsBinary = documents?.hasUnencodedBinaryFile() === true;
      if (!needsJson && bodyFormat !== 'json' && restoredParts.json) {
        parsed.json_body = '';
      }
      const incompleteParts = incompletePartsList({
        json: needsJson || restoredParts.json,
        binary: needsBinary || restoredParts.binary,
      });
      const hasRestoredFormatIncomplete = (bodyFormat === 'json' && restoredParts.json)
        || (bodyFormat === 'binary' && restoredParts.binary);
      const closeToken = needsJson || needsBinary ? crypto.randomUUID() : undefined;
      const initialRevision = crypto.randomUUID();
      const closedEntry = {
        ...parsed,
        uuid,
        history_id: uuid,
        revision: initialRevision,
        ...(closeToken !== undefined && { close_token: closeToken }),
        ...(closeToken === undefined && hasRestoredFormatIncomplete && { incomplete_close: true }),
        ...(incompleteParts.length > 0 && { incomplete_parts: incompleteParts }),
        closed_at: Date.now(),
      };
      const pendingKeys = new Set([uuid]);
      let targetUuid = uuid;
      let provisionalCommitted = false;
      const closeOpId = crypto.randomUUID();
      uncommittedCloseEntries.set(closeOpId, { ...closedEntry, provisional_committed: false });

      const pending = (async () => {
        const stored = await enqueueRunHistoryTask(async () => {
          const next = await closeSharedHistoryTab(db, closedEntry, windowId, currentRetention());
          provisionalCommitted = true;
          targetUuid = next.entryId;
          historyCache = next.retained;
          historyCacheError = null;
          if (closeToken === undefined) {
            uncommittedCloseEntries.delete(closeOpId);
          } else {
            uncommittedCloseEntries.set(closeOpId, {
              ...closedEntry,
              uuid: next.entryId,
              history_id: next.entryId,
              provisional_committed: true,
            });
          }
          return next;
        });
        targetUuid = stored.entryId;
        if (targetUuid !== uuid) {
          pendingKeys.add(targetUuid);
          pendingCloseUpdates.set(targetUuid, pending);
        }
        broadcastSync(['history']);
        if (workspaceReady) sync_shared_storage();
        if (closeToken === undefined) {
          scheduleWorkspaceSave();
          return null;
        }
        const {
          patch,
          remainingParts,
          errors: readErrors,
        } = await resolvePendingClosePatch({
          needsJson,
          needsBinary,
          restoredParts,
          fallbackJsonBody: closedEntry.json_body,
          ensureJsonBody: body => documents.ensureJsonBody(body),
          ensureAttachment: () => documents.ensureAttachment(),
        });
        for (const readError of readErrors) {
          console.warn('Could not save closed request update:', readError);
        }
        const result = await enqueueRunHistoryTask(async () => {
          const patched = await patchSharedHistoryEntryWithRevision(
            db,
            targetUuid,
            patch,
            closeToken,
            null,
            remainingParts,
          );
          uncommittedCloseEntries.delete(closeOpId);
          if (patched.patched) {
            historyCache = await readSharedHistory(db);
            historyCacheError = null;
          }
          return patched;
        });
        scheduleWorkspaceSave();
        clearFailedCloseUpdate(targetUuid, closeToken);
        if (result.patched) {
          broadcastSync(['history']);
          if (workspaceReady) sync_shared_storage();
        }
        return result.patched ? { fromRevision: result.fromRevision, toRevision: result.toRevision } : null;
      })().catch(async error => {
        console.warn('Could not save closed request update:', error);
        if (!provisionalCommitted && uncommittedCloseEntries.delete(closeOpId)) {
          scheduleWorkspaceSave();
        }
        if (closeToken !== undefined) {
          const message = formatStorageError(error);
          if (provisionalCommitted) {
            try {
              const marked = await enqueueRunHistoryTask(async () => {
                const res = await markSharedHistoryCloseFailed(db, targetUuid, closeToken);
                uncommittedCloseEntries.delete(closeOpId);
                if (res.marked) {
                  historyCache = await readSharedHistory(db);
                  historyCacheError = null;
                }
                return res;
              });
              scheduleWorkspaceSave();
              if (marked.marked) {
                clearFailedCloseUpdate(targetUuid, closeToken);
                broadcastSync(['history']);
                if (workspaceReady) sync_shared_storage();
                return { fromRevision: marked.fromRevision, toRevision: marked.toRevision };
              }
              return null;
            } catch (markError) {
              console.warn('Could not mark failed closed request in shared history:', markError);
            }
          }
          failedCloseUpdates.set(targetUuid, { closeToken, message });
        }
        return null;
      }).finally(() => {
        for (const key of pendingKeys) {
          if (pendingCloseUpdates.get(key) === pending) pendingCloseUpdates.delete(key);
        }
      });
      pendingCloseUpdates.set(uuid, pending);
    }
    queueMicrotask(() => {
      tabs.get(tab)?.dispose();
      tabs.delete(tab);
    });
    scheduleWorkspaceSave();
  };

  const archiveTab = (tab, payload, text, replaceId, expectedRevision) => {
    void Promise.resolve().then(() => documentsFor(tab).archive(payload, text, replaceId, expectedRevision)).then(
      id => finish_archive(tab, '', id),
      error => finish_archive(tab, formatStorageError(error), ''),
    );
  };

  const throwStorageCacheError = error => {
    void reloadCollectionsFromDatabase(ALL_COLLECTIONS, { syncOpenTabs: true, notifyUi: true });
    throw error;
  };

  let cancelSearch;
  let lastSearchSnapshot;
  const listSavedRequests = (list, query, snapshots, searchId) => {
    if (list === 'archive') {
      if (archiveCacheError ?? dbOpenError) throwStorageCacheError(archiveCacheError ?? dbOpenError);
      return JSON.stringify(listArchivedRequestsFromEntries(archiveCache));
    }
    if (list === 'cancel_search') {
      lastSearchSnapshot = undefined;
      return cancelSearch?.();
    }
    if (list === 'search') {
      cancelSearch?.();
      lastSearchSnapshot = undefined;
      const filters = JSON.parse(query);
      const rawOpenTabs = JSON.parse(snapshots);
      let cancelled = false;
      let worker;
      let timer;
      const stop = () => {
        cancelled = true;
        if (timer !== undefined) {
          clearTimeout(timer);
          timer = undefined;
        }
        worker?.terminate();
        worker = undefined;
        if (cancelSearch === stop) cancelSearch = undefined;
      };
      cancelSearch = stop;
      const finish = (
        entries,
        error = '',
        frozenOpen = [],
        frozenClosed = [],
        frozenArchive = [],
        tagColors = '',
        sentOpenUuids = new Set(),
      ) => {
        if (cancelled) return;
        stop();
        if (!error && Array.isArray(entries)) {
          const openByRowId = new Map(frozenOpen.map(tab => [`history:${tab.history_id ?? tab.id}`, tab]));
          const historyByRowId = new Map(frozenClosed.map(entry => [`history:${historyEntryId(entry)}`, entry]));
          const archiveByRowId = new Map(frozenArchive.map(entry => [`archive:${entry.id}`, entry]));
          const seenOpen = new Set();
          const seenHistory = new Set();
          const seenArchive = new Set();
          const matchedOpenTabs = [];
          const matchedHistory = [];
          const matchedArchive = [];
          const failedCloseErrors = new Map();
          for (const entry of entries) {
            if (entry.open === true) {
              if (seenOpen.has(entry.id)) continue;
              const match = openByRowId.get(entry.id);
              if (match) {
                seenOpen.add(entry.id);
                matchedOpenTabs.push({
                  rowIds: [`open:${match.id}`, entry.id],
                  item: structuredClone(match),
                });
                const isSentOpenTab = match.request?.last_run_at != null
                  || (typeof match.uuid === 'string' && sentOpenUuids.has(match.uuid));
                if (isSentOpenTab && !seenHistory.has(entry.id)) {
                  seenHistory.add(entry.id);
                  const exportedUuid = match.uuid ?? match.history_id ?? crypto.randomUUID();
                  matchedHistory.push({
                    rowIds: [`open:${match.id}`, entry.id],
                    item: structuredClone({
                      ...match,
                      uuid: exportedUuid,
                      history_id: exportedUuid,
                    }),
                  });
                }
                if (match.incomplete_body === true) {
                  failedCloseErrors.set(entry.id, INCOMPLETE_BODY_HISTORY_ERROR);
                  failedCloseErrors.set(`open:${match.id}`, INCOMPLETE_BODY_HISTORY_ERROR);
                }
              }
            } else if (entry.id.startsWith('history:')) {
              if (seenHistory.has(entry.id)) continue;
              const match = historyByRowId.get(entry.id);
              if (match) {
                seenHistory.add(entry.id);
                matchedHistory.push({
                  rowIds: [entry.id],
                  item: structuredClone(match),
                });
                const closeFailure = findAffectedCloseFailure([match], failedCloseUpdates);
                if (closeFailure) failedCloseErrors.set(entry.id, closeFailure);
              }
            } else if (entry.id.startsWith('archive:')) {
              if (seenArchive.has(entry.id)) continue;
              const match = archiveByRowId.get(entry.id);
              if (match) {
                seenArchive.add(entry.id);
                matchedArchive.push({
                  rowIds: [entry.id],
                  item: structuredClone(match),
                });
              }
            }
          }
          lastSearchSnapshot = {
            searchId,
            openTabs: matchedOpenTabs,
            history: matchedHistory,
            archive: matchedArchive,
            failedCloseErrors,
            tagColors,
          };
        }
        finish_request_search(searchId, JSON.stringify(entries ?? []), error);
      };

      const includeOpenTabs = filters.sources?.open !== false;
      const includeHistory = filters.sources?.history !== false;
      const includeArchive = filters.sources?.archive !== false;
      const pendingActive = includeOpenTabs
        ? Promise.all(rawOpenTabs.map(fillTabSnapshotForSearch))
        : Promise.resolve([]);
      pendingActive.catch(() => {});

      void Promise.resolve().then(async () => {
        await db.ensureOpen();
        dbOpenError = null;
        if (includeHistory) {
          await Promise.all(Array.from(pendingCloseUpdates.values()));
          await enqueueRunHistoryTask.idle();
        }
        if (cancelled) return;
        const active = await pendingActive;
        if (cancelled) return;
        const activeRetention = includeHistory ? currentRetention() : null;
        let healedOrphans = false;
        let sharedEntries = [];
        if (includeHistory) {
          const cleaned = await clearOrphanedCloseTokens(db);
          healedOrphans = cleaned.healed.length > 0;
          sharedEntries = await refreshHistoryCache({ throwOnError: true });
          if (includeOpenTabs && active.length > 0) {
            reconcileActiveOpenTabUuids(active, sharedEntries);
          }
        }
        const [archiveInputs, tagColors] = await Promise.all([
          includeArchive
            ? refreshArchiveCache({ throwOnError: true }).then(entries => entries.slice().reverse())
            : Promise.resolve([]),
          readMetaValue(db, META_TAGS_KEY).catch(() => requestTags),
        ]);
        if (healedOrphans) {
          broadcastSync(['history']);
          if (workspaceReady) queueMicrotask(() => sync_shared_storage());
        }
        if (cancelled) return;
        const activeUuids = new Set(active.map(tab => tab.uuid).filter(Boolean));
        const sentOpenUuids = new Set(sharedEntries.map(historyEntryId));
        const closedInputs = includeHistory
          ? prepareClosedHistoryForSearch(
            pruneClosedTabs(
              visibleSharedHistory(sharedEntries, windowId, openTabIds(), activeUuids),
              activeRetention,
            ),
            failedCloseUpdates,
          )
          : [];
        const frozenOpen = structuredClone(active);
        const frozenClosed = structuredClone(closedInputs);
        const frozenArchive = structuredClone(archiveInputs);
        worker = new Worker(new URL('./request-search-worker.js', import.meta.url), { type: 'module' });
        timer = setTimeout(
          () => finish([], 'Search took too long. Try a narrower filter or simpler regular expression.'),
          5000,
        );
        worker.onmessage = ({ data }) => finish(
          data.entries,
          data.error,
          frozenOpen,
          frozenClosed,
          frozenArchive,
          tagColors,
          sentOpenUuids,
        );
        worker.onerror = () => finish([], 'Could not search requests.');
        worker.postMessage({
          query: filters,
          active: frozenOpen,
          closed: frozenClosed,
          archive: frozenArchive,
        });
      }).catch(error => {
        if (cancelled) return;
        stop();
        finish_request_search(searchId, '[]', formatStorageError(error));
      });
      return;
    }

    if (historyCacheError ?? dbOpenError) throwStorageCacheError(historyCacheError ?? dbOpenError);
    queueMicrotask(() => syncOpenTabUuidsFromStorage(true));
    const historyEntries = visibleSharedHistory(historyCache, windowId, openTabIds());
    const closed = pruneClosedTabs(historyEntries, currentRetention());
    return JSON.stringify(closed.map(entry => {
      const { archive_id, request, revision } = entry;
      const name = entry.name;
      const openElsewhere = entry.active_in_window === true && entry.owner_window_id !== windowId
        && liveWindowIds.has(entry.owner_window_id);
      return {
        id: historyEntryId(entry),
        method: request.method,
        url: request.url,
        ...(openElsewhere && { open_elsewhere: true }),
        ...(revision != null && { revision }),
        ...(name != null && { name }),
        ...(archive_id != null && { archive_id }),
        ...(Array.isArray(request.tags) && request.tags.length > 0 && { tags: request.tags }),
        created_at: request.created_at,
        last_run_at: request.last_run_at,
      };
    }));
  };

  const previewSavedRequest = (list, id, snapshot, optionsJson) => {
    const options = optionsJson ? JSON.parse(optionsJson) : {};
    if (typeof options.search_id === 'number') {
      const selected = selectSearchSnapshotItem(lastSearchSnapshot, {
        searchId: options.search_id,
        list,
        id,
        openTab: typeof options.open_tab === 'number' ? options.open_tab : null,
      });
      return JSON.stringify(selected.source === 'archive'
        ? requestPreview(selected.item.request)
        : requestPreview(historyRequestPreview(selected.item)));
    }
    if (list === 'archive') {
      if (archiveCacheError ?? dbOpenError) throwStorageCacheError(archiveCacheError ?? dbOpenError);
      return JSON.stringify(readArchivedPreviewFromEntries(archiveCache, id, options.expected_revision));
    }
    if (snapshot) {
      return JSON.stringify(requestPreview(historyRequestPreview(fillTabSnapshot(JSON.parse(snapshot)))));
    }
    if (historyCacheError ?? dbOpenError) throwStorageCacheError(historyCacheError ?? dbOpenError);
    const entry = historyCache.find(tab => historyEntryId(tab) === id);
    if (!entry) throw new Error('This request is no longer in history.');
    if (typeof options.expected_revision === 'string' && (entry.revision ?? '') !== options.expected_revision) {
      throw new Error('This request was changed or replaced in history. Reload and try again.');
    }
    return JSON.stringify(requestPreview(historyRequestPreview(entry)));
  };

  const deleteSavedRequest = (list, id, expectedRevisionOrOpenUuids) => {
    const clear = id == null || id === '';
    if (clear) {
      if (list !== 'archive' && list !== 'history') {
        void Promise.resolve().then(() => finish_saved_request_delete('Unsupported saved request list.'));
        return;
      }
      void (async () => {
        if (list === 'history') {
          await Promise.all(Array.from(pendingCloseUpdates.values()));
        }
        await enqueueRunHistoryTask(async () => {
          if (list === 'archive') {
            const updated = await clearArchive(db);
            dbOpenError = null;
            archiveCache = updated.archive;
            archiveCacheError = null;
            historyCache = updated.history;
            historyCacheError = null;
            broadcastSync(['archive', 'history']);
            return;
          }
          const openUuids = typeof expectedRevisionOrOpenUuids === 'string' && expectedRevisionOrOpenUuids
            ? new Set(JSON.parse(expectedRevisionOrOpenUuids))
            : null;
          const cleared = await clearSharedHistory(db, windowId, openTabIds(), openUuids);
          dbOpenError = null;
          historyCache = cleared.retained;
          historyCacheError = null;
          liveWindowIds = cleared.activeWindowIds;
          const retainedIds = new Set(cleared.retained.map(historyEntryId));
          for (const key of Array.from(failedCloseUpdates.keys())) {
            if (!retainedIds.has(key)) failedCloseUpdates.delete(key);
          }
          broadcastSync(['history']);
        });
      })().then(
        () => finish_saved_request_delete(''),
        error => finish_saved_request_delete(formatStorageError(error)),
      );
      return;
    }

    const expectedRevision = expectedRevisionOrOpenUuids;
    void enqueueRunHistoryTask(async () => {
      if (list === 'archive') {
        const updated = await removeArchivedRequest(db, id, expectedRevision);
        archiveCache = updated.archive;
        archiveCacheError = null;
        historyCache = updated.history;
        historyCacheError = null;
        broadcastSync(['archive', 'history']);
        return;
      }
      const freshHistory = await refreshHistoryCache({ throwOnError: true });
      const entry = freshHistory.find(tab => historyEntryId(tab) === id);
      if (!entry) throw new Error('This request is no longer in history.');
      const actualRevision = entry.revision ?? '';
      if (typeof expectedRevision === 'string' && actualRevision !== expectedRevision) {
        throw new Error('This request was changed or replaced in history. Reload and try again.');
      }
      const target = historyEntryId(entry);
      const removed = await removeSharedHistory(db, id, expectedRevision);
      if (!removed.matched) {
        throw new Error('This request was changed or replaced in history. Reload and try again.');
      }
      await refreshHistoryCache({ throwOnError: true });
      clearFailedCloseUpdate(target);
      clearFailedCloseUpdate(id);
      broadcastSync(['history']);
    }).then(
      () => finish_saved_request_delete(''),
      error => finish_saved_request_delete(formatStorageError(error)),
    );
  };

  const restoreSavedRequest = (list, id, expectedRevision) => {
    let openedTab = null;
    void Promise.resolve().then(async () => {
      if (list === 'history') {
        const pending = pendingCloseUpdates.get(String(id));
        const closeTransition = pending ? await pending : null;
        const cleaned = await clearOrphanedCloseTokens(db);
        const freshHistory = await refreshHistoryCache({ throwOnError: true });
        const entry = freshHistory.find(tab => historyEntryId(tab) === id);
        if (!entry) throw new Error('This request is no longer in history.');
        const ownerActive = entry.active_in_window === true
          && await isWindowActive(db, entry.owner_window_id);
        const healedTransition = cleaned.healed.find(item => item.id === String(id)) ?? null;
        if (cleaned.healed.length > 0) {
          broadcastSync(['history']);
          if (workspaceReady) queueMicrotask(() => sync_shared_storage());
        }
        const entryKey = historyEntryId(entry);
        const { hadIncompleteBody } = classifyHistoryReopen(entry, failedCloseUpdates);
        const actualRevision = entry.revision ?? '';
        const matchesCloseTransition = closeTransition !== null
          && typeof expectedRevision === 'string'
          && expectedRevision === closeTransition.fromRevision
          && actualRevision === closeTransition.toRevision;
        const matchesOrphanHeal = healedTransition !== null
          && typeof expectedRevision === 'string'
          && expectedRevision === healedTransition.fromRevision
          && actualRevision === healedTransition.toRevision;
        if (
          typeof expectedRevision === 'string'
          && actualRevision !== expectedRevision
          && !matchesCloseTransition
          && !matchesOrphanHeal
        ) {
          throw new Error('This request was changed or replaced in history. Reload and try again.');
        }
        const expectedEntryRevision = typeof entry.revision === 'string' && entry.revision.length > 0
          ? entry.revision
          : null;
        const expectedEntryJson = JSON.stringify(entry);
        const {
          history_id: _historyId,
          revision: _revision,
          owner_window_id: _windowId,
          owner_tab_id: _tabId,
          active_in_window: _active,
          close_token: _closeToken,
          close_window_id: _closeWindowId,
          incomplete_close: _incompleteClose,
          incomplete_body: _incompleteBody,
          incomplete_parts: _incompleteParts,
          json_body,
          attachment,
          closed_at,
          ...record
        } = entry;
        record.uuid = ownerActive
          ? crypto.randomUUID()
          : (record.uuid ?? _historyId ?? crypto.randomUUID());
        const current = JSON.parse(save_open_tabs() || '{"tabs":[]}');
        record.id = pickUnusedTabId(current);
        const file = restoreBinaryFile(attachment);
        const tab = open_history_request(JSON.stringify(record));
        openedTab = tab;
        closedTabs.delete(tab);
        const documents = documentsFor(tab);
        await documents.loadArchivedJson(json_body ?? '');
        if (file) documents.setBinaryFile(file, attachment);
        const restoredParts = inferIncompleteParts(
          hadIncompleteBody ? { ...entry, incomplete_body: true } : entry,
          { attachmentFailed: Boolean(attachment && !file) },
        );
        if (restoredParts.json || restoredParts.binary) {
          documents.markBodyIncomplete(restoredParts);
        }
        if (!ownerActive) {
          await enqueueRunHistoryTask(async () => {
            if (_active === true && await isWindowActive(db, _windowId)) {
              throw new Error('This request is now open in another window. Reload history and try again.');
            }
            const transferred = await transferOrRemoveRestoredHistory(db, id, {
              tabId: tab,
              windowId,
              hasBeenRun: record.request?.last_run_at != null,
              expectedEntryJson,
              expectedRevision: expectedEntryRevision,
              allowActive: _active === true,
            });
            if (!transferred.matched) {
              throw new Error('This request was changed or replaced in history. Reload history and try again.');
            }
            await refreshHistoryCache();
            clearFailedCloseUpdate(entryKey);
            clearFailedCloseUpdate(id);
            broadcastSync(['history']);
          });
        }
        return;
      }
      const { body, ...request } = await readArchivedRequest(db, id, expectedRevision);
      const binary = request.body_format === 'binary';
      if (!binary && typeof body !== 'string') throw new Error('The archived request body is invalid.');
      const file = binary ? restoreBinaryFile(body) : undefined;
      const text = !binary && request.body_format !== 'json' ? body : '';
      const tab = open_archived_request(id, JSON.stringify(request), text);
      openedTab = tab;
      const documents = documentsFor(tab);
      // Every tab needs a JSON document, even when archived with another format; otherwise switching
      // to JSON leaves an editor without syntax updates whose Send fails with "not ready to save".
      await documents.loadArchivedJson(request.body_format === 'json' ? body : '');
      if (file) documents.setBinaryFile(file, body);
      else if (binary && body) documents.markBodyIncomplete({ binary: true });
    }).then(
      () => {
        finish_saved_request_restore('');
        scheduleWorkspaceSave();
      },
      error => {
        if (openedTab !== null) {
          closedTabs.add(openedTab);
          tabs.get(openedTab)?.dispose();
          tabs.delete(openedTab);
        }
        finish_saved_request_restore(formatStorageError(error));
      },
    );
  };

  const fileInput = document.createElement('input');
  fileInput.type = 'file';
  fileInput.hidden = true;
  document.body.append(fileInput);
  let fileTab;
  let jsonFileTab;
  const jsonFileInput = document.createElement('input');
  jsonFileInput.type = 'file';
  jsonFileInput.accept = '.json,.json5,application/json,application/json5';
  jsonFileInput.hidden = true;
  document.body.append(jsonFileInput);
  jsonFileInput.addEventListener('change', () => {
    const file = jsonFileInput.files?.[0];
    jsonFileInput.value = '';
    if (file && !closedTabs.has(jsonFileTab)) void documentsFor(jsonFileTab).openRequestFile(file);
  });
  const bodyAction = (tab, response, action) => {
    if (action === 'open') {
      jsonFileTab = tab;
      jsonFileInput.click();
    } else if (response && action === 'open_html') {
      if (!closedTabs.has(tab)) tabs.get(tab)?.openHtmlResponse();
    } else {
      queueMicrotask(() => {
        if (!closedTabs.has(tab)) void documentsFor(tab).bodyAction(response, action);
      });
    }
  };
  const pickBinary = tab => {
    fileTab = tab;
    fileInput.click();
  };
  const clearBinary = tab => {
    tabs.get(tab)?.clearBinaryFile();
  };
  fileInput.addEventListener('change', () => {
    const file = fileInput.files?.[0];
    fileInput.value = '';
    if (file && !closedTabs.has(fileTab)) documentsFor(fileTab).setBinaryFile(file);
  });

  let initialMetadata = '';
  let initialResponse;
  if (initial) {
    const { response, ...initialRequest } = initial;
    initialResponse = response;
    initialMetadata = response
      ? JSON.stringify({ ...initialRequest, response: { ...response, body: undefined } })
      : JSON.stringify(initialRequest);
  }

  const persistOpenTabs = ({ flush = false } = {}) => {
    if (!rememberTabs || !workspaceReady || (!flush && pageClosing)) return Promise.resolve();
    let session;
    let pendingCloses;
    try {
      const raw = save_open_tabs();
      if (!raw) return Promise.resolve();
      session = JSON.parse(raw);
      session.tabs.forEach(fillTabSnapshot);
      pendingCloses = Array.from(uncommittedCloseEntries.values());
    } catch (error) {
      console.warn('Could not snapshot the request workspace:', error);
      return Promise.resolve();
    }
    return enqueueWorkspaceTask(async () => {
      if (!rememberTabs || !workspaceReady || (!flush && pageClosing)) return;
      try {
        await writeOpenTabsSnapshot(db, windowId, session, pendingCloses);
        refreshActiveWindow();
        await enqueueRunHistoryTask(async () => {
          const synced = await syncSharedRunHistory(db, session.tabs, windowId, currentRetention());
          historyCache = synced.retained;
          historyCacheError = null;
          // New revisions must reach other windows, or their restore/delete of these rows fails as "changed".
          if (synced.changed) broadcastSync(['history']);
        });
      } catch (error) {
        console.warn('Could not save the request workspace:', error);
      }
    });
  };

  function scheduleWorkspaceSave() {
    if (!rememberTabs || saveQueued) return;
    saveQueued = true;
    queueMicrotask(() => {
      saveQueued = false;
      void persistOpenTabs();
    });
  }

  const restoreOpenTabs = () => {
    if (!restoredOpenTabsSnapshot) return false;
    let session;
    try {
      session = structuredClone(restoredOpenTabsSnapshot);
      session.tabs = (session.tabs ?? []).filter(tab => !isClosedTab(tab));
      reconcileRestoredTabUuids(session.tabs, historyCache, previousWindowId, previousWindowActive);
      const metadata = session.tabs.map(({ json_body, attachment, incomplete_body, incomplete_parts, ...tab }) => tab);
      if (!restore_open_tabs(JSON.stringify({ ...session, tabs: metadata }))) return false;
    } catch (error) {
      console.warn('Could not restore open request tabs:', error);
      return false;
    }
    for (const tab of session.tabs) {
      const { id, json_body: body, attachment } = tab;
      const documents = documentsFor(id);
      documents.loadRequest(typeof body === 'string' ? body : '', 'request.json5', { clearIncomplete: false });
      let restoredAttachment = false;
      if (attachment) {
        try {
          const file = restoreBinaryFile(attachment);
          if (file) {
            documents.setBinaryFile(file, attachment);
            restoredAttachment = true;
          }
        } catch (error) {
          console.warn('Could not restore request attachment:', error);
        }
      }
      const restoredParts = tabRestoredIncompleteParts(
        tab,
        historyCache,
        previousWindowId,
        previousWindowActive,
        restoredAttachment,
      );
      if (restoredParts.json || restoredParts.binary) {
        documents.markBodyIncomplete(restoredParts);
      }
    }
    return true;
  };

  const recoverPreviousWindowHistory = () => {
    if (dbOpenError) return;
    const recoveredPendingCloses = previousWindowActive
      ? []
      : (Array.isArray(restoredOpenTabsSnapshot?.pending_closes) ? restoredOpenTabsSnapshot.pending_closes : []);
    void enqueueRunHistoryTask(async () => {
      if (pageClosing || !workspaceReady) return;
      const activeRetention = currentRetention();
      let changed = false;
      if (!previousWindowActive && recoveredPendingCloses.length > 0) {
        for (const pendingEntry of recoveredPendingCloses) {
          try {
            await recoverPendingCloseTab(db, pendingEntry, previousWindowId ?? windowId, activeRetention);
            changed = true;
          } catch (error) {
            console.warn('Could not recover pending closed request:', error);
          }
        }
      }
      if (!previousWindowActive && previousWindowId && previousWindowId !== windowId) {
        try {
          const reclaimed = await reclaimWindowHistory(db, previousWindowId, windowId, openTabIds(), true);
          if (reclaimed.changed) changed = true;
        } catch (error) {
          console.warn('Could not reclaim window history:', error);
        }
      }
      try {
        const cleaned = await clearOrphanedCloseTokens(db);
        if (cleaned.healed.length > 0) changed = true;
      } catch (error) {
        console.warn('Could not clean orphaned history entries:', error);
      }
      if (!previousWindowActive && previousWindowId && previousWindowId !== windowId) {
        await persistOpenTabs();
        await deleteOpenTabsSnapshotIfInactive(db, previousWindowId).catch(() => {});
      }
      await pruneInactiveOpenTabs(db, windowId).catch(() => {});
      if (changed) {
        await refreshHistoryCache();
        broadcastSync(['history']);
        if (workspaceReady) sync_shared_storage();
      }
    }).catch(error => {
      console.warn('Could not recover previous window history:', error);
    });
  };

  const ready = history => queueMicrotask(() => {
    retention = parseRetentionFromDefaults(requestDefaults) ?? JSON.parse(history);
    workspaceReady = true;
    // The color scheme can also change during async graphics init.
    applyColorScheme(THEME_HOST);
    // Start after ClientView exists so the initial clipboard check isn't dropped during async graphics init.
    if (!pageClosing) clipboardMonitor.start();
    const restored = rememberTabs && restoreOpenTabs();
    if (rememberTabs) recoverPreviousWindowHistory();
    if (remoteTransferBusy) {
      try {
        set_transfer_busy(remoteTransferBusy);
      } catch (error) {
        console.warn('Could not restore transfer overlay:', error);
      }
    }
    if (restored) {
      scheduleWorkspaceSave();
      return;
    }
    if (!initial) return;
    const documents = documentsFor(0);
    documents.loadRequest(initial.request);
    if (initialResponse) {
      try { documents.openResponse(initialResponse); }
      catch (error) { documents.reportResponseError(error); }
    }
  });

  const persistRequestDefaults = value => {
    requestDefaults = value;
    const next = JSON.parse(value).history;
    const policyChanged = next.mode !== retention.mode || next[next.mode] !== retention[retention.mode];
    retention = next;
    void enqueueRunHistoryTask(async () => {
      try {
        await writeMetaValue(db, META_DEFAULTS_KEY, value);
        dbOpenError = null;
        if (policyChanged) {
          const stored = await pruneSharedHistory(db, retention);
          historyCache = stored.retained;
          historyCacheError = null;
          broadcastSync(['defaults', 'history']);
        } else {
          broadcastSync(['defaults']);
        }
      } catch (error) {
        console.warn('Could not save request defaults:', error);
      }
    });
  };

  const persistRequestTags = value => {
    requestTags = value;
    void writeMetaValue(db, META_TAGS_KEY, value)
      .then(() => {
        dbOpenError = null;
        broadcastSync(['tags']);
      })
      .catch(error => {
        console.warn('Could not save request tags:', error);
      });
  };

  const onPageShow = event => {
    pageClosing = false;
    if (!event.persisted) return;
    startSyncChannel();
    void transferLock.syncRemoteState();
    refreshActiveWindow();
    startActiveWindowRefresh();
    if (!rememberTabs || !workspaceReady) return;
    void enqueueRunHistoryTask(async () => {
      if (pageClosing || !workspaceReady) return;
      try {
        await reclaimWindowHistory(db, windowId, windowId, openTabIds(), true);
        await Promise.all([refreshHistoryCache(), refreshArchiveCache()]);
        syncOpenTabUuidsFromStorage(true);
        scheduleWorkspaceSave();
        broadcastSync(['history']);
      } catch (error) {
        console.warn('Could not reclaim window history:', error);
      }
    });
  };
  window.addEventListener('pageshow', onPageShow);
  window.addEventListener('focus', onWindowResume);

  const stopContextMenu = preserveNativeContextMenu(() => consume_custom_context_menu());
  const clipboardMonitor = createClipboardMonitor({
    detect: value => looks_like_curl(value),
    onChange: available => set_clipboard_curl(available),
  });
  const importCurl = () => {
    void clipboardMonitor.readFresh().catch(() => '').then(text => {
      if (import_curl(text) >= 0) scheduleWorkspaceSave();
    });
  };
  let canvasHovered = false;
  const resetCanvasHover = () => {
    canvasHovered = false;
  };

  const exportRequests = optionsJson => {
    let options;
    try {
      options = JSON.parse(optionsJson);
    } catch (error) {
      void Promise.resolve().then(() => finish_export(error?.message ?? String(error)));
      return;
    }
    void Promise.resolve().then(() => transferLock.runExclusive('export', async () => {
      if (options.kind === 'search') {
        const snapshot = lastSearchSnapshot;
        if (!snapshot || snapshot.searchId !== options.search_id) {
          throw new Error('The matching requests are no longer available to export.');
        }
        const {
          history: matchedHistory,
          archive: matchedArchive,
          tagColors,
        } = selectSearchSnapshotForExport(snapshot, options.row_ids);
        const payload = await exportEntriesToPayload({
          includeHistory: matchedHistory.length > 0,
          includeArchive: matchedArchive.length > 0,
          storedHistory: matchedHistory,
          archived: matchedArchive,
          tagColors,
        });
        downloadFile(exportFileName('http-client-search-export'), jsonBlob(JSON.stringify(payload, null, 2)));
        finish_export('');
        return;
      }

      const includeHistory = options.include_history === true;
      const includeArchive = options.include_archive === true;
      if (includeHistory) {
        await Promise.all(Array.from(pendingCloseUpdates.values()));
        await enqueueRunHistoryTask.idle();
        await enqueueWorkspaceTask.idle();
      }
      const exportNow = Date.now();
      const activeRetention = currentRetention();
      let storedHistory = [];
      let healedOrphans = false;
      if (includeHistory) {
        const cleaned = await clearOrphanedCloseTokens(db, exportNow);
        healedOrphans = cleaned.healed.length > 0;
      }
      const readStores = [STORE_META];
      if (includeHistory) readStores.push(STORE_HISTORY);
      if (includeArchive) readStores.push(STORE_ARCHIVE);
      const { sharedEntries, archived, tagColors } = await db.runTransaction(
        readStores,
        'readonly',
        async stores => {
          const [historyRows, archiveRows, tagRecord] = await Promise.all([
            includeHistory ? stores.history.getAll() : Promise.resolve(null),
            includeArchive ? stores.archive.getAll() : Promise.resolve(null),
            stores.meta.get(META_TAGS_KEY),
          ]);
          return {
            sharedEntries: historyRows,
            archived: archiveRows ? sortArchiveEntries(archiveRows) : [],
            tagColors: tagRecord?.value ?? '',
          };
        },
      );
      requestTags = tagColors;
      if (includeHistory) {
        historyCache = sharedEntries;
        historyCacheError = null;
        storedHistory = pruneClosedTabs(sharedEntries, activeRetention, exportNow);
        const closeFailure = findAffectedCloseFailure(storedHistory, failedCloseUpdates);
        if (closeFailure) throw new Error(closeFailure);
      }
      if (includeArchive) {
        archiveCache = archived;
        archiveCacheError = null;
      }
      dbOpenError = null;
      if (healedOrphans) {
        broadcastSync(['history']);
        if (workspaceReady) queueMicrotask(() => sync_shared_storage());
      }
      const payload = await exportEntriesToPayload({
        includeHistory,
        includeArchive,
        storedHistory,
        archived,
        tagColors,
        now: exportNow,
      });
      downloadFile(exportFileName('http-client-export'), jsonBlob(JSON.stringify(payload, null, 2)));
      finish_export('');
    })).catch(error => {
      finish_export(formatStorageError(error));
    });
  };

  const importFileInput = document.createElement('input');
  importFileInput.type = 'file';
  importFileInput.accept = '.json,application/json';
  importFileInput.hidden = true;
  document.body.append(importFileInput);
  const importSession = createPendingImportController();
  const pickImportFile = () => {
    if (importSession.isApplying() || transferLock.isLocallyActive() || remoteTransferBusy) return;
    importFileInput.click();
  };
  importFileInput.addEventListener('change', () => {
    const file = importFileInput.files?.[0];
    importFileInput.value = '';
    resetCanvasHover();
    if (!file || transferLock.isLocallyActive() || remoteTransferBusy) return;
    const selectionId = importSession.beginSelection();
    if (selectionId === null) return;
    void Promise.resolve().then(async () => {
      try {
        const text = await file.text();
        if (!importSession.isCurrentSelection(selectionId)) return;
        const parsed = parseImportPayload(text);
        const hasHistory = parsed.history !== undefined;
        const hasArchive = parsed.archive !== undefined;
        const previewNow = Date.now();
        let existingHistory = [];
        let existingArchive = [];
        let activeWindowIds = new Set();
        let openTabs = [];
        let activeRetention = null;
        const previewReads = [];
        if (hasHistory) {
          previewReads.push(
            refreshHistoryCache({ throwOnError: true }).then(list => { existingHistory = list; }),
            readActiveWindowIds(db, previewNow).then(ids => { activeWindowIds = ids; }),
          );
        }
        if (hasArchive) {
          previewReads.push(
            refreshArchiveCache({ throwOnError: true }).then(list => { existingArchive = list; }),
          );
        }
        await Promise.all(previewReads);
        if (!importSession.isCurrentSelection(selectionId)) return;
        if (hasHistory) {
          const openSession = JSON.parse(save_open_tabs() || '{"tabs":[]}');
          openTabs = openSession.tabs ?? [];
          activeRetention = currentRetention();
        }
        const preview = computeImportPreview({
          parsed,
          existingHistory,
          openTabs,
          retention: activeRetention,
          isolateOpenTabs: true,
          windowId,
          isOwnerWindowActive: owner => activeWindowIds.has(owner),
          now: previewNow,
        });
        const { historyFingerprint, archiveFingerprint } = computeCollectionFingerprints({
          existingHistory,
          existingArchive,
        });
        if (!importSession.setReady(selectionId, {
          fileName: file.name,
          parsed,
          replaceHistoryCount: preview.replaceHistoryCount,
          replaceArchiveCount: preview.replaceArchiveCount,
          addEvictedHistoryCount: preview.addEvictedHistoryCount,
          historyFingerprint,
          archiveFingerprint,
        })) {
          return;
        }
        open_import_dialog(JSON.stringify({
          file_name: file.name,
          history_count: parsed.history?.length ?? null,
          replace_history_count: preview.replaceHistoryCount,
          archive_count: parsed.archive?.length ?? null,
          replace_archive_count: preview.replaceArchiveCount,
          add_evicted_history_count: preview.addEvictedHistoryCount,
          error: null,
        }));
      } catch (error) {
        if (!importSession.setFailed(selectionId)) return;
        open_import_dialog(JSON.stringify({
          file_name: file.name,
          history_count: null,
          replace_history_count: null,
          archive_count: null,
          replace_archive_count: null,
          add_evicted_history_count: 0,
          error: formatStorageError(error),
        }));
      }
    });
  });

  const importResult = (mode, error, extra = {}) => JSON.stringify({
    mode: mode === 'replace' ? 'replace' : 'add',
    has_history: false,
    has_archive: false,
    added_history: 0,
    skipped_history: 0,
    pruned_history: 0,
    evicted_history: 0,
    dropped_history: 0,
    added_archive: 0,
    skipped_archive: 0,
    imported_tags: [],
    updated_replace_history_count: null,
    updated_replace_archive_count: null,
    updated_add_evicted_history_count: null,
    error,
    ...extra,
  });

  const applyImport = (mode, openTabsJson) => {
    if (mode === 'cancel') {
      importSession.cancel();
      return;
    }
    const applyToken = importSession.beginApply(mode);
    if (!applyToken) {
      void Promise.resolve().then(() => {
        finish_import(importResult(mode, 'No import file is loaded.'));
      });
      return;
    }
    const pending = applyToken.pending;
    const finishApplyResult = (payload, clearPending = false) => {
      importSession.finishApply(applyToken, clearPending);
      finish_import(payload);
    };
    void enqueueRunHistoryTask(async () => {
      if (!importSession.isCurrentApply(applyToken)) return;
      await transferLock.runExclusive('import', async () => {
        if (!importSession.isCurrentApply(applyToken)) return;
        importSession.markCommitStarted(applyToken);
        const openSession = JSON.parse(openTabsJson || '{"tabs":[]}');
        const importNow = Date.now();
        acquireImportUnloadGuard();
        let result;
        try {
          result = await commitImportToDatabase(db, {
            parsed: pending.parsed,
            mode,
            openTabs: openSession.tabs ?? [],
            nextTabId: openSession.next_tab_id ?? 0,
            retention: currentRetention(),
            windowId,
            now: importNow,
            expectedPreview: {
              addEvictedHistoryCount: pending.addEvictedHistoryCount,
              replaceHistoryCount: pending.replaceHistoryCount,
              replaceArchiveCount: pending.replaceArchiveCount,
              historyFingerprint: pending.historyFingerprint,
              archiveFingerprint: pending.archiveFingerprint,
            },
          });
        } finally {
          releaseImportUnloadGuard();
        }
        dbOpenError = null;
        if (result.stalePreview) {
          if (mode === 'add') {
            pending.addEvictedHistoryCount = result.stalePreview.addEvictedHistoryCount;
            finishApplyResult(importResult(
              mode,
              'Saved history or retention limits changed while this dialog was open. Review the updated warning and confirm again.',
              { updated_add_evicted_history_count: result.stalePreview.addEvictedHistoryCount },
            ), false);
            return;
          }
          pending.replaceHistoryCount = result.stalePreview.replaceHistoryCount;
          pending.replaceArchiveCount = result.stalePreview.replaceArchiveCount;
          pending.historyFingerprint = result.stalePreview.historyFingerprint;
          pending.archiveFingerprint = result.stalePreview.archiveFingerprint;
          finishApplyResult(importResult(
            mode,
            'Saved requests, retention limits, or open tabs changed while this dialog was open. Review the updated warning and confirm again.',
            {
              updated_replace_history_count: result.stalePreview.replaceHistoryCount,
              updated_replace_archive_count: result.stalePreview.replaceArchiveCount,
            },
          ), false);
          return;
        }
        if (result.archiveChanged) {
          archiveCache = result.nextArchive;
          archiveCacheError = null;
        }
        if (result.historyChanged) {
          historyCache = result.nextHistory;
          historyCacheError = null;
        }
        if (mode === 'replace' && result.counts.has_history) failedCloseUpdates.clear();
        const changedCollections = [
          ...(result.historyChanged ? ['history'] : []),
          ...(result.archiveChanged ? ['archive'] : []),
        ];
        if (changedCollections.length > 0) broadcastSync(changedCollections);
        finishApplyResult(importResult(mode, null, { ...result.counts, imported_tags: result.importedTags }), true);
      });
    }).catch(error => {
      if (!importSession.isCurrentApply(applyToken)) return;
      finishApplyResult(importResult(mode, formatStorageError(error)), false);
    }).finally(() => {
      importSession.finishApply(applyToken, false);
    });
  };

  const { dark, overridden, darkTheme, lightTheme } = readColorScheme();
  try {
    run(
      dark, overridden, darkTheme, lightTheme, readCustomThemes(), inter, mono, interItalic, asapSharp, send, queueEdit, loadRequest,
      pickBinary, clearBinary, downloadResponse, bodyAction, closeTab, archiveTab, duplicateTab,
      importCurl, ready, initialMetadata, requestDefaults, persistRequestDefaults,
      listSavedRequests, restoreSavedRequest, deleteSavedRequest, previewSavedRequest,
      requestTags, persistRequestTags, exportRequests, pickImportFile, applyImport,
      new URL(sbomUrl, window.location.href).href,
      new URL('./NOTICE', window.location.href).href,
    );
  } catch (error) {
    transferLock.dispose();
    activeImportLockCount = 0;
    window.removeEventListener('beforeunload', onBeforeUnload);
    importFileInput.remove();
    window.removeEventListener('pageshow', onPageShow);
    window.removeEventListener('focus', onWindowResume);
    stopActiveWindowRefresh();
    closeSyncChannel();
    releaseWindowLock();
    void markWindowInactive(db, windowId).catch(() => {});
    stopContextMenu();
    throw error;
  }

  const stopEditorShortcuts = installEditorShortcuts(({ key, shift, repeat }) =>
    handle_editor_shortcut(key, shift, repeat),
  );
  const copyResponseSelection = event => {
    if (!event.clipboardData) return;
    const text = selected_response_text();
    if (!text) return;
    event.clipboardData.setData('text/plain', text);
    event.preventDefault();
    void clipboardMonitor.record(text);
  };
  document.addEventListener('copy', copyResponseSelection);
  const hasBinaryDropPayload = dataTransfer => {
    const types = Array.from(dataTransfer?.types ?? []);
    return types.includes('Files') || types.includes('text/plain');
  };
  const binaryDropTarget = event => {
    const canvas = document.querySelector('canvas');
    if (!canvas) return -1;
    const rect = canvas.getBoundingClientRect();
    return binary_drop_tab(event.clientX - rect.left, event.clientY - rect.top);
  };
  let dragOverTab = -1;
  const setDragOverTab = tab => {
    if (tab < 0 && dragOverTab < 0) return;
    dragOverTab = tab;
    set_binary_drag_over(tab);
  };
  const onDragOver = event => {
    const tab = hasBinaryDropPayload(event.dataTransfer) ? binaryDropTarget(event) : -1;
    if (tab < 0) {
      setDragOverTab(-1);
      return;
    }
    event.preventDefault();
    event.dataTransfer.dropEffect = 'copy';
    setDragOverTab(tab);
  };
  const onDragLeave = event => {
    if (event.relatedTarget === null) setDragOverTab(-1);
  };
  const onDragEnd = () => {
    resetCanvasHover();
    setDragOverTab(-1);
  };
  const onDrop = event => {
    resetCanvasHover();
    setDragOverTab(-1);
    const tab = binaryDropTarget(event);
    if (tab < 0 || closedTabs.has(tab)) return;
    const file = extractBinaryFile(event.dataTransfer, 'dropped');
    if (!file) return;
    event.preventDefault();
    documentsFor(tab).setBinaryFile(file);
  };
  const onPaste = event => {
    const text = event.clipboardData?.getData('text/plain') ?? '';
    if (text) void clipboardMonitor.record(text);
    if (text && paste_request_cookies(text)) {
      event.preventDefault();
      event.stopImmediatePropagation();
      return;
    }
    const tab = binary_paste_tab();
    if (tab < 0 || closedTabs.has(tab)) return;
    const file = extractBinaryFile(event.clipboardData, 'pasted');
    if (!file) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    documentsFor(tab).setBinaryFile(file);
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
  window.addEventListener('blur', resetCanvasHover);
  window.addEventListener('pointerenter', onPointerEnter, { capture: true });
  window.addEventListener('pointerleave', onPointerLeave, { capture: true });
  window.addEventListener('pointermove', onPointerMove, { capture: true });
  window.addEventListener('dragover', onDragOver);
  window.addEventListener('dragleave', onDragLeave);
  window.addEventListener('dragend', onDragEnd);
  window.addEventListener('drop', onDrop);
  window.addEventListener('paste', onPaste, { capture: true });

  const stopThemeControls = installThemeControls(THEME_HOST);
  const onVisibilityChange = () => {
    if (document.visibilityState === 'visible') onWindowResume();
    else if (rememberTabs && document.visibilityState === 'hidden') void persistOpenTabs();
  };
  document.addEventListener('visibilitychange', onVisibilityChange);

  window.addEventListener('pagehide', event => {
    const flushPromise = rememberTabs && workspaceReady && !pageClosing
      ? persistOpenTabs({ flush: true })
      : Promise.resolve();
    pageClosing = true;
    const suspendedImport = importSession.suspendActiveApply();
    if (event.persisted && suspendedImport) {
      try {
        finish_import(importResult(
          suspendedImport.mode,
          'Import was paused when this page became inactive. Review and confirm again.',
        ));
      } catch (error) {
        console.warn('Could not reset paused import dialog:', error);
      }
    }
    stopActiveWindowRefresh();
    // Callbacks queued behind the flush never run once the page is discarded (reload, close), so
    // drop the heartbeat now. Otherwise the next load sees this window as alive for up to a week.
    if (!event.persisted) {
      releaseWindowLock();
      void markWindowInactive(db, windowId).catch(() => {});
    }
    if (!event.persisted || pendingCloseUpdates.size === 0) {
      void Promise.resolve(flushPromise).finally(() => {
        if (!event.persisted) {
          return Promise.all([
            releaseWindowHistory(db, windowId).catch(() => {}),
            markWindowInactive(db, windowId).catch(() => {}),
          ]).finally(() => {
            closeSyncChannel();
            void db.close();
          });
        }
        // A bfcache restore may resume this chain after pageshow re-registered the window.
        if (!pageClosing) return undefined;
        return markWindowInactive(db, windowId).catch(() => {});
      });
    }
    if (event.persisted) return;
    transferLock.dispose();
    activeImportLockCount = 0;
    window.removeEventListener('beforeunload', onBeforeUnload);
    importSession.cancel();
    importFileInput.remove();
    cancelSearch?.();
    for (const documents of tabs.values()) documents.dispose();
    transport.dispose?.();
    document.removeEventListener('visibilitychange', onVisibilityChange);
    window.removeEventListener('pageshow', onPageShow);
    window.removeEventListener('focus', onWindowResume);
    stopThemeControls();
    stopHistory();
    stopPreservingPaste();
    stopNativeCopy();
    stopContextMenu();
    stopEditorShortcuts();
    clipboardMonitor.stop();
    document.removeEventListener('copy', copyResponseSelection);
    window.removeEventListener('blur', resetCanvasHover);
    window.removeEventListener('pointerenter', onPointerEnter, { capture: true });
    window.removeEventListener('pointerleave', onPointerLeave, { capture: true });
    window.removeEventListener('pointermove', onPointerMove, { capture: true });
    window.removeEventListener('dragover', onDragOver);
    window.removeEventListener('dragleave', onDragLeave);
    window.removeEventListener('dragend', onDragEnd);
    window.removeEventListener('drop', onDrop);
    window.removeEventListener('paste', onPaste, { capture: true });
  });
}
