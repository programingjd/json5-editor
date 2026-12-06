import { loadFonts } from '../../editor/src/font-loader.js';
import asapSharpUrl from '../../assets/fonts/AsapSharp.woff2?url';
import { readColorScheme, observeColorScheme } from '../../editor/src/color-scheme.js';
import sbomUrl from '../../assets/sbom.json?url';
import {
  installEditorShortcuts, preserveHistoryMouseButtons, preserveNativeContextMenu,
} from '../../editor/src/browser-shortcuts.js';
import { DocumentClient } from '../../editor/src/document-client.js';
import '../../editor/src/editor-shell.css';
import { extractBinaryFile, isHtmlResponse, prepareRequestBody } from './transport.js';
import {
  ARCHIVE_KEY, archiveRequest, listArchivedRequests, readArchivedPreview, readArchivedRequest,
  removeArchivedRequest, readArchive, requestPreview, restoreBinaryFile, serializeBinaryFile,
} from './request-archive.js';
import {
  SHARED_HISTORY_KEY, clearSharedHistoryArchiveId, closeSharedHistoryTab, historyEntryId,
  historyRequestPreview, isClosedTab, pickUnusedTabId, pruneClosedTabs, readSharedHistory,
  reclaimWindowHistory, releaseWindowHistory, removeSharedHistory, storeOpenTabsOnly,
  storeWorkspace, syncSharedRunHistory, transferOrRemoveRestoredHistory, upsertSharedRunHistory,
  visibleSharedHistory, writeSharedHistory,
} from './request-history.js';
import { createClipboardMonitor } from './clipboard-monitor.js';
import init, {
  advance_body_preparation, apply_syntax, begin_response, binary_drop_tab, binary_paste_tab,
  body_preparation_progress, cancel_body_preparation, consume_custom_context_menu, finish_archive,
  finish_saved_request_restore, open_archived_request, open_history_request,
  finish_body_action, finish_request_error, finish_request_search, handle_editor_shortcut,
  import_curl, install_body, install_non_json_response, looks_like_curl, mark_request_run,
  paste_request_cookies, prepare_body, restore_open_tabs, run, save_open_tabs,
  selected_response_text, set_binary_drag_over, set_binary_file, set_clipboard_curl,
  set_color_scheme, set_request_loading, sync_shared_storage,
} from './wasm/gpui_http_client_web.js';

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

function createTabDocuments(tab, transport, rememberTabs, onRun) {
  let disposed = false;
  let responseDownload;
  let responseHtml;
  let responseHtmlUrl;
  let pendingRestore;
  let sourceBody;
  let originalRequestBody;
  let pendingRequestBody;
  const finish = (response, action, error = '') =>
    finish_body_action(tab, response, action, 0, '', String(error));
  const bodyEditor = (response, metadata) => ({
    prepare_json5_file: (id, view) => prepare_body(tab, response, id, view),
    advance_json5_file_preparation: id => advance_body_preparation(tab, response, id),
    json5_file_preparation_progress: id => body_preparation_progress(tab, response, id),
    cancel_json5_file_preparation: id => cancel_body_preparation(tab, response, id),
    open_prepared_json5_file: (_name, _view, highlights, folds, brackets, diagnostics) => {
      const installed = install_body(tab, response, metadata(), highlights, folds, brackets, diagnostics);
      if (installed && response) responseDownload = undefined;
      if (installed && !response) {
        originalRequestBody = pendingRequestBody ?? originalRequestBody;
        sourceBody = originalRequestBody;
        pendingRequestBody = undefined;
        if (pendingRestore) {
          pendingRestore.resolve();
          pendingRestore = undefined;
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
    pendingRequestBody = undefined;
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
    onConverted: (revision, content, error = '') =>
      finish_body_action(tab, false, 'convert', revision, content, error),
  });
  const readJsonBody = (convertToJson = false, minimizeJson = false) => new Promise((resolve, reject) => {
    const formatting = minimizeJson ? (convertToJson ? 'minimize' : 'minimize-json') : 'keep';
    pendingBodies.push({ resolve, reject });
    requestDocuments.save('HTTP request', formatting, convertToJson);
  });
  const stageRequestBody = body => { sourceBody = body; };
  const loadRequest = (body, name = 'request.json5') => {
    if (disposed) return;
    pendingRequestBody = body;
    try { requestDocuments.openText(name, body); }
    catch (error) {
      requestDocuments.abortOpen();
      set_request_loading(tab, false);
      rejectRequestBody(error);
    }
  };
  const loadArchivedJson = body => new Promise((resolve, reject) => {
    pendingRestore = { resolve, reject };
    loadRequest(body);
  });
  const queueEdit = payload => {
    sourceBody = undefined;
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
    (name, body) => downloadFile(name, new Blob([body], { type: 'application/json;charset=utf-8' })),
    reportResponseError,
    { onSaveError: error => finish(true, 'download', error) });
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
            loadRequest(originalRequestBody, requestDocuments.originalDocument.name);
          }
          break;
        case 'convert':
          if (!response) requestDocuments.convertToJson();
          break;
        case 'download': {
          const name = documents.originalDocument?.name ?? (response ? 'response.json' : 'request.json5');
          if (response) documents.save(name, 'keep');
          else downloadFile(name, new Blob([await readJsonBody()], { type: 'application/json;charset=utf-8' }));
          break;
        }
      }
    } catch (error) {
      finish(response, action, error?.message ?? error);
    }
  };
  const openRequestFile = async file => {
    try { loadRequest(await file.text(), file.name); }
    catch (error) { finish(false, 'open', error?.message ?? error); }
  };
  let binaryFile;
  let savedAttachment;
  const setBinaryFile = (file, encoded) => {
    binaryFile = file;
    savedAttachment = encoded;
    set_binary_file(tab, file.name, file.size);
    if (!rememberTabs || encoded) return;
    void serializeBinaryFile(file).then(attachment => {
      if (!disposed && binaryFile === file) savedAttachment = attachment;
    }, error => console.warn('Could not remember request attachment:', error));
  };
  const clearBinaryFile = () => {
    binaryFile = undefined;
    savedAttachment = undefined;
  };
  const copyRequestTo = async (destination, editorBody) => {
    const draft = jsonBodyForStorage(editorBody);
    destination.stageRequestBody(draft);
    // File contents are immutable. Each tab still owns its attachment choice.
    if (binaryFile) destination.setBinaryFile(binaryFile, savedAttachment);
    const body = sourceBody === undefined && requestDocuments.active
      ? await readJsonBody().catch(() => draft)
      : draft;
    destination.loadRequest(body);
  };
  const send = (payload, text) => {
    const { convert_json_on_send, minimize_json_on_send, ...request } = JSON.parse(payload);
    // Request host permissions synchronously inside the user gesture before yielding.
    let permissionCheck;
    try {
      const pending = transport.prepareSend?.(request);
      permissionCheck = pending ? Promise.resolve(pending) : undefined;
      permissionCheck?.catch(() => {});
    } catch (error) {
      permissionCheck = Promise.reject(error);
      permissionCheck.catch(() => {});
    }
    // Return to GPUI after its click handler releases the view.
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
  const archive = async (payload, text, replaceId) => {
    const request = JSON.parse(payload);
    let body = text;
    if (request.body_format === 'json') {
      body = await readJsonBody();
    } else if (request.body_format === 'binary' && binaryFile) {
      body = savedAttachment ?? await serializeBinaryFile(binaryFile);
    }
    return archiveRequest({ ...request, body }, replaceId);
  };
  const dispose = () => {
    disposed = true;
    clearResponseHtml();
    for (const pending of pendingBodies.splice(0)) pending.reject(new Error('Request tab closed'));
    pendingRestore?.reject(new Error('Request tab closed'));
    pendingRestore = undefined;
    for (const documents of [requestDocuments, responseDocuments]) {
      documents.abortOpen();
      documents.worker?.terminate();
    }
  };
  // Keep the exact original bytes until the request editor is changed.
  const jsonBodyForStorage = editorBody => sourceBody ?? editorBody ?? '';
  const attachment = () => savedAttachment;
  return { loadRequest, loadArchivedJson, stageRequestBody, copyRequestTo, queueEdit, openResponse, reportResponseError, send, archive, setBinaryFile, clearBinaryFile, downloadResponse, openHtmlResponse, bodyAction, openRequestFile, dispose, jsonBodyForStorage, attachment };
}

const openTabsKey = 'json5-http-client.open-tabs.v1';
const windowIdKey = 'json5-http-client.window-id.v1';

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
  isolateOpenTabs = false,
  openTabsStorage = isolateOpenTabs ? sessionStorage : localStorage,
  sharedStorage = localStorage,
} = {}) {
  const stopHistory = preserveHistoryMouseButtons();
  const [{ inter, mono, interItalic }, asapSharp] = await Promise.all([loadFonts(), loadTitleFont(), init()]);
  const tabs = new Map();
  const closedTabs = new Set();
  const openTabIds = () => new Set(Array.from(tabs.keys()).filter(id => !closedTabs.has(id)));
  let previousWindowId = null;
  let windowId;
  if (isolateOpenTabs) {
    try {
      previousWindowId = openTabsStorage.getItem(windowIdKey);
    } catch {
      // Session storage may be unavailable; treat as a fresh window.
    }
    windowId = crypto.randomUUID();
    try {
      openTabsStorage.setItem(windowIdKey, windowId);
    } catch (error) {
      console.warn('Could not remember window identity:', error);
    }
  }
  const documentsFor = tab => {
    if (!tabs.has(tab)) tabs.set(tab, createTabDocuments(tab, transport, rememberTabs, () => {
      mark_request_run(tab);
      recordRunTabInHistory(tab);
      scheduleWorkspaceSave();
    }));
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
  let workspaceReady = false;
  let retention;
  let closedHistory = [];
  let saveQueued = false;
  const fillTabSnapshot = tab => {
    const documents = tabs.get(tab.id);
    tab.json_body = documents?.jsonBodyForStorage(tab.json_body) ?? tab.json_body ?? '';
    tab.attachment = documents?.attachment();
    return tab;
  };
  const currentHistory = () => (isolateOpenTabs
    ? readSharedHistory(sharedStorage, SHARED_HISTORY_KEY)
    : closedHistory);
  const recordRunTabInHistory = tab => {
    if (!isolateOpenTabs || !rememberTabs || !workspaceReady) return;
    try {
      const raw = save_open_tabs();
      if (!raw) return;
      const session = JSON.parse(raw);
      const snapshot = session.tabs.find(entry => entry.id === tab);
      if (!snapshot) return;
      const stored = upsertSharedRunHistory(
        sharedStorage,
        SHARED_HISTORY_KEY,
        fillTabSnapshot(snapshot),
        windowId,
        retention,
      );
      if (stored.droppedForSpace) {
        console.warn('Browser storage is full. Removed the oldest closed requests to save history.');
      }
    } catch (error) {
      console.warn('Could not save run request to history:', error);
    }
  };
  const closeTab = (tab, snapshot) => {
    closedTabs.add(tab);
    if (rememberTabs && snapshot) {
      const closedEntry = { ...fillTabSnapshot(JSON.parse(snapshot)), closed_at: Date.now() };
      if (isolateOpenTabs) {
        const stored = closeSharedHistoryTab(sharedStorage, SHARED_HISTORY_KEY, closedEntry, windowId, retention);
        if (stored.droppedForSpace) {
          console.warn('Browser storage is full. Removed the oldest closed requests to save history.');
        }
      } else {
        closedHistory.push(closedEntry);
      }
    }
    queueMicrotask(() => {
      tabs.get(tab)?.dispose();
      tabs.delete(tab);
    });
    scheduleWorkspaceSave();
  };
  const archiveTab = (tab, payload, text, replaceId) => {
    void Promise.resolve().then(() => documentsFor(tab).archive(payload, text, replaceId)).then(
      id => finish_archive(tab, '', id),
      error => finish_archive(tab, error?.message ?? String(error), ''),
    );
  };
  let cancelSearch;
  const listSavedRequests = (list, query, snapshots, searchId) => {
    if (list === 'archive') return JSON.stringify(listArchivedRequests());
    if (list === 'cancel_search') return cancelSearch?.();
    const historyEntries = isolateOpenTabs
      ? visibleSharedHistory(currentHistory(), windowId, openTabIds())
      : closedHistory;
    const closed = pruneClosedTabs(historyEntries, retention);
    if (list === 'search') {
      cancelSearch?.();
      const filters = JSON.parse(query);
      const active = JSON.parse(snapshots).map(fillTabSnapshot);
      const worker = new Worker(new URL('./request-search-worker.js', import.meta.url), { type: 'module' });
      const finish = (entries, error = '') => {
        stop();
        finish_request_search(searchId, JSON.stringify(entries ?? []), error);
      };
      const timer = setTimeout(() => finish([], 'Search took too long. Try a narrower filter or simpler regular expression.'), 5000);
      const stop = () => {
        clearTimeout(timer);
        worker.terminate();
        if (cancelSearch === stop) cancelSearch = undefined;
      };
      cancelSearch = stop;
      worker.onmessage = ({ data }) => finish(data.entries, data.error);
      worker.onerror = () => finish([], 'Could not search requests.');
      try {
        worker.postMessage({
          query: filters, active,
          closed: filters.sources.history ? closed : [],
          archive: filters.sources.archive ? readArchive().reverse() : [],
        });
      } catch (error) {
        stop();
        throw error;
      }
      return;
    }
    return JSON.stringify(closed.map(entry => {
      const { archive_id, request } = entry;
      const name = entry.name;
      return {
        id: historyEntryId(entry), method: request.method, url: request.url,
        ...(name != null && { name }),
        ...(archive_id != null && { archive_id }),
        ...(Array.isArray(request.tags) && request.tags.length > 0 && { tags: request.tags }),
        created_at: request.created_at, last_run_at: request.last_run_at,
      };
    }));
  };
  const findHistoryRequest = id => {
    const entry = currentHistory().find(tab => historyEntryId(tab) === id);
    if (!entry) throw new Error('This request is no longer in history.');
    return entry;
  };
  const previewSavedRequest = (list, id, snapshot) => JSON.stringify(list === 'archive'
    ? readArchivedPreview(id)
    : requestPreview(historyRequestPreview(snapshot
      ? fillTabSnapshot(JSON.parse(snapshot))
      : findHistoryRequest(id))));
  const deleteSavedRequest = (list, id) => {
    if (list === 'archive') {
      removeArchivedRequest(id);
      if (isolateOpenTabs) {
        clearSharedHistoryArchiveId(sharedStorage, SHARED_HISTORY_KEY, id, retention);
        return;
      }
      for (const tab of closedHistory) {
        if (tab.archive_id === id) delete tab.archive_id;
      }
      const raw = openTabsStorage.getItem(openTabsKey);
      if (raw) {
        const session = JSON.parse(raw);
        let changed = false;
        for (const tab of session.tabs ?? []) {
          if (isClosedTab(tab) && tab.archive_id === id) {
            delete tab.archive_id;
            changed = true;
          }
        }
        if (changed) openTabsStorage.setItem(openTabsKey, JSON.stringify(session));
      }
      return;
    }
    const entry = findHistoryRequest(id);
    if (isolateOpenTabs) {
      removeSharedHistory(sharedStorage, SHARED_HISTORY_KEY, id, retention);
      return;
    }
    const raw = openTabsStorage.getItem(openTabsKey);
    if (raw) {
      const session = JSON.parse(raw);
      session.tabs = session.tabs.filter(tab => tab.id !== entry.id || !isClosedTab(tab));
      openTabsStorage.setItem(openTabsKey, JSON.stringify(session));
    }
    closedHistory = closedHistory.filter(tab => tab.id !== entry.id);
  };
  const restoreSavedRequest = (list, id) => {
    // The WASM click handler must release the workspace before creating a tab.
    void Promise.resolve().then(async () => {
      if (list === 'history') {
        const {
          history_id: _historyId,
          owner_window_id: _windowId,
          owner_tab_id: _tabId,
          active_in_window: _active,
          json_body,
          attachment,
          closed_at,
          ...record
        } = findHistoryRequest(id);
        if (isolateOpenTabs) {
          const current = JSON.parse(save_open_tabs() || '{"tabs":[]}');
          record.id = pickUnusedTabId(current, record.id);
        }
        const file = restoreBinaryFile(attachment);
        const tab = open_history_request(JSON.stringify(record));
        closedTabs.delete(tab);
        const documents = documentsFor(tab);
        await documents.loadArchivedJson(json_body ?? '');
        if (file) documents.setBinaryFile(file, attachment);
        if (isolateOpenTabs) {
          transferOrRemoveRestoredHistory(
            sharedStorage,
            SHARED_HISTORY_KEY,
            id,
            tab,
            windowId,
            record.request?.last_run_at != null,
            retention,
          );
        } else {
          closedHistory = closedHistory.filter(entry => entry.id !== tab);
        }
        return;
      }
      const { body, ...request } = readArchivedRequest(id);
      const binary = request.body_format === 'binary';
      if (!binary && typeof body !== 'string') throw new Error('The archived request body is invalid.');
      const file = binary ? restoreBinaryFile(body) : undefined;
      const text = !binary && request.body_format !== 'json' ? body : '';
      const tab = open_archived_request(id, JSON.stringify(request), text);
      const documents = documentsFor(tab);
      if (request.body_format === 'json') await documents.loadArchivedJson(body);
      if (file) documents.setBinaryFile(file, body);
    }).then(
      () => {
        finish_saved_request_restore('');
        scheduleWorkspaceSave();
      },
      error => finish_saved_request_restore(error?.message ?? String(error)),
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
  const persistOpenTabs = () => {
    if (!rememberTabs || !workspaceReady) return;
    try {
      const raw = save_open_tabs();
      if (!raw) return;
      const session = JSON.parse(raw);
      session.tabs.forEach(fillTabSnapshot);
      if (isolateOpenTabs) {
        const stored = storeOpenTabsOnly(openTabsStorage, openTabsKey, session);
        if (stored.omittedAttachments) {
          console.warn('Request attachments exceeded browser storage. Saved the open tabs without attachments.');
        }
        syncSharedRunHistory(sharedStorage, SHARED_HISTORY_KEY, session.tabs, windowId, retention);
        return;
      }
      const stored = storeWorkspace(openTabsStorage, openTabsKey, session, closedHistory, retention);
      closedHistory = stored.retained;
      if (stored.droppedForSpace) {
        console.warn('Browser storage is full. Removed the oldest closed requests to save open tabs.');
      }
      if (stored.omittedAttachments) {
        console.warn('Request attachments exceeded browser storage. Saved the open tabs without attachments.');
      }
    } catch (error) {
      console.warn('Could not save the request workspace:', error);
    }
  };
  function scheduleWorkspaceSave() {
    if (!rememberTabs || saveQueued) return;
    saveQueued = true;
    queueMicrotask(() => {
      saveQueued = false;
      persistOpenTabs();
    });
  }
  const restoreOpenTabs = () => {
    let session;
    try {
      const raw = openTabsStorage.getItem(openTabsKey);
      if (!raw) return false;
      session = JSON.parse(raw);
      if (!isolateOpenTabs) {
        closedHistory = session.tabs.filter(isClosedTab);
      }
      session.tabs = session.tabs.filter(tab => !isClosedTab(tab));
      // Rust only needs the active tab metadata. The browser owns draft bodies and files.
      const metadata = session.tabs.map(({ json_body, attachment, ...tab }) => tab);
      if (!restore_open_tabs(JSON.stringify({ ...session, tabs: metadata }))) return false;
    } catch (error) {
      console.warn('Could not restore open request tabs:', error);
      return false;
    }
    for (const { id, json_body: body, attachment } of session.tabs) {
      const documents = documentsFor(id);
      documents.loadRequest(typeof body === 'string' ? body : '');
      if (!attachment) continue;
      try {
        const file = restoreBinaryFile(attachment);
        if (file) documents.setBinaryFile(file, attachment);
      } catch (error) {
        console.warn('Could not restore request attachment:', error);
      }
    }
    if (isolateOpenTabs && previousWindowId) {
      try {
        reclaimWindowHistory(sharedStorage, SHARED_HISTORY_KEY, previousWindowId, windowId, openTabIds(), retention);
      } catch (error) {
        console.warn('Could not reclaim window history:', error);
      }
    }
    return true;
  };
  const ready = history => queueMicrotask(() => {
    retention = JSON.parse(history);
    workspaceReady = true;
    if (rememberTabs && restoreOpenTabs()) {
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
  const requestDefaultsKey = 'json5-http-client.request-defaults';
  const requestTagsKey = 'json5-http-client.request-tags';
  let requestDefaults = '';
  let requestTags = '';
  try {
    requestDefaults = sharedStorage.getItem(requestDefaultsKey) ?? '';
    requestTags = sharedStorage.getItem(requestTagsKey) ?? '';
  } catch {
    // Storage can be unavailable. Start with the built-in defaults.
  }
  const persistRequestDefaults = value => {
    sharedStorage.setItem(requestDefaultsKey, value);
    const next = JSON.parse(value).history;
    const policyChanged = next.mode !== retention.mode || next[next.mode] !== retention[retention.mode];
    retention = next;
    if (policyChanged) {
      if (isolateOpenTabs) {
        const stored = writeSharedHistory(sharedStorage, SHARED_HISTORY_KEY, currentHistory(), retention);
        if (stored.droppedForSpace) {
          console.warn('Browser storage is full. Removed the oldest closed requests to save history.');
        }
      } else {
        scheduleWorkspaceSave();
      }
    }
  };
  const persistRequestTags = value => {
    try {
      sharedStorage.setItem(requestTagsKey, value);
    } catch (error) {
      console.warn('Could not save request tags:', error);
    }
  };
  const onStorage = event => {
    if (event.storageArea && event.storageArea !== sharedStorage) return;
    if (event.key === requestDefaultsKey) {
      try {
        retention = JSON.parse(event.newValue || '{}').history ?? retention;
      } catch {
        // Ignore malformed cross-tab settings updates.
      }
    }
    if (isolateOpenTabs && workspaceReady && (event.key === null
        || [ARCHIVE_KEY, SHARED_HISTORY_KEY, requestTagsKey, requestDefaultsKey].includes(event.key))) {
      sync_shared_storage();
    }
  };
  const onPageShow = event => {
    if (!event.persisted || !isolateOpenTabs || !rememberTabs || !workspaceReady) return;
    try {
      reclaimWindowHistory(sharedStorage, SHARED_HISTORY_KEY, windowId, windowId, openTabIds(), retention);
    } catch (error) {
      console.warn('Could not reclaim window history:', error);
    }
  };
  if (isolateOpenTabs) {
    window.addEventListener('storage', onStorage);
    window.addEventListener('pageshow', onPageShow);
  }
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
  try {
    run(readColorScheme().dark, inter, mono, interItalic, asapSharp, send, queueEdit, loadRequest, pickBinary, clearBinary, downloadResponse, bodyAction, closeTab, archiveTab, duplicateTab, importCurl, ready,
      initialMetadata, requestDefaults, persistRequestDefaults, listSavedRequests, restoreSavedRequest, deleteSavedRequest, previewSavedRequest,
      requestTags, persistRequestTags,
      new URL(sbomUrl, window.location.href).href,
      new URL('./NOTICE', window.location.href).href);
  } catch (error) {
    if (isolateOpenTabs) {
      window.removeEventListener('storage', onStorage);
      window.removeEventListener('pageshow', onPageShow);
    }
    stopContextMenu();
    throw error;
  }
  clipboardMonitor.start();
  const stopEditorShortcuts = installEditorShortcuts(({ key, shift, repeat }) =>
    handle_editor_shortcut(key, shift, repeat),
  );
  // Browser menu commands can send a copy event without a keydown.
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
  let canvasHovered = false;
  const resetCanvasHover = () => {
    canvasHovered = false;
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
  let dark = readColorScheme().dark;
  const stopTheme = observeColorScheme(state => {
    if (dark === state.dark) return;
    dark = state.dark;
    set_color_scheme(dark);
  });
  if (rememberTabs) {
    document.addEventListener('visibilitychange', () => {
      if (document.visibilityState === 'hidden') persistOpenTabs();
    });
  }
  window.addEventListener('pagehide', event => {
    persistOpenTabs();
    if (isolateOpenTabs && rememberTabs && workspaceReady) {
      try {
        releaseWindowHistory(sharedStorage, SHARED_HISTORY_KEY, windowId, retention);
      } catch (error) {
        console.warn('Could not release window history:', error);
      }
    }
    if (event.persisted) return;
    cancelSearch?.();
    for (const documents of tabs.values()) documents.dispose();
    transport.dispose?.();
    if (isolateOpenTabs) {
      window.removeEventListener('storage', onStorage);
      window.removeEventListener('pageshow', onPageShow);
    }
    stopTheme();
    stopHistory();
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
