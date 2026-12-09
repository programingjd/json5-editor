import { attachmentToDataUrl, dataUrlToStoredAttachment, sortArchiveEntries } from './request-archive.js';
import { STORE_ARCHIVE, STORE_HISTORY, STORE_META } from './request-db.js';
import {
  extractActiveWindowIdsFromMeta, historyEntryId, incompletePartsList,
  normalizeIncompleteParts, pruneClosedTabs, readLockedWindowIds, syncHistoryStore,
} from './request-history.js';

export const EXPORT_FORMAT = 'gpui-http-client-export';
export const EXPORT_VERSION = 1;
export const INCOMPLETE_HISTORY_ERROR = 'A recently closed request did not finish saving its body or attachment.';
export const RECOVERED_INCOMPLETE_HISTORY_ERROR = 'A closed request in history did not finish saving its body or attachment before its window closed. Delete it from history, or reopen it and replace or clear its body before exporting.';
export const INCOMPLETE_BODY_HISTORY_ERROR = 'A request in history has not finished saving its body or attachment. Wait for it to finish, delete it from history, or replace or clear its body before exporting.';
export const INCOMPLETE_BODY_ARCHIVE_ERROR = 'This request has not finished saving its body or attachment. Wait for it to finish, or replace or clear its body before archiving.';
export const TRANSFER_LOCK_NAME = 'gpui-http-client.transfer';
export const TRANSFER_LOCK_IMPORT_NAME = 'gpui-http-client.transfer:import';
export const TRANSFER_LOCK_EXPORT_NAME = 'gpui-http-client.transfer:export';
export const TRANSFER_BUSY_ERROR = 'Another import or export is already in progress in another tab. Wait for it to finish and try again.';

const MAX_TAB_ID = 0xfffffffe;
const MAX_U32 = 0xffffffff;
const MAX_DATE_MS = 8_640_000_000_000_000;
const VALID_METHODS = new Set(['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS']);
const VALID_BODY_FORMATS = new Set(['json', 'url_encoded', 'multi_part', 'text', 'binary', 'no_body']);
const VALID_PANELS = new Set(['params', 'body', 'headers', 'cookies', 'settings']);
const BASE64_DATA_URL_RE = /^data:[^,]*;base64,([\s\S]*)$/;
const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
// Storage-only fields that never leave the browser or come back from an import file.
const INTERNAL_HISTORY_FIELDS = [
  'owner_window_id', 'owner_tab_id', 'active_in_window', 'close_token', 'close_window_id',
  'incomplete_close', 'incomplete_body', 'incomplete_parts', 'revision',
];

const isPlainObject = value => value !== null && typeof value === 'object' && !Array.isArray(value);
const isNullish = value => value === undefined || value === null;
const isU32 = value => Number.isInteger(value) && value >= 0 && value <= MAX_U32;
const isValidTabId = value => Number.isInteger(value) && value >= 0 && value < MAX_TAB_ID;
const hasCloseToken = entry => typeof entry?.close_token === 'string' && entry.close_token.length > 0;
const toAsciiLowerCase = value => value.replace(/[A-Z]/g, ch => String.fromCharCode(ch.charCodeAt(0) + 32));

function nonEmptyString(value) {
  if (typeof value !== 'string') return undefined;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : undefined;
}

function withoutFields(value, fields) {
  const copy = { ...value };
  for (const field of fields) delete copy[field];
  return copy;
}

function invalid(condition, message) {
  if (condition) throw new Error(message);
}

// --- Export -----------------------------------------------------------------------------------

function toTagColorMap(tagColors) {
  let list = tagColors instanceof Map
    ? Array.from(tagColors, ([name, color]) => ({ name, color }))
    : tagColors;
  if (typeof list === 'string') {
    try {
      list = list.trim() ? JSON.parse(list) : [];
    } catch {
      list = [];
    }
  }
  const map = new Map();
  for (const tag of Array.isArray(list) ? list : []) {
    const name = nonEmptyString(tag?.name);
    const color = nonEmptyString(tag?.color);
    if (name && color && !map.has(toAsciiLowerCase(name))) map.set(toAsciiLowerCase(name), color);
  }
  return map;
}

function cloneRequestWithTags(request, colorMap) {
  if (!isPlainObject(request)) return request;
  const next = structuredClone(request);
  if (Array.isArray(next.tags) && next.tags.length > 0) {
    next.tags = next.tags
      .filter(tag => nonEmptyString(tag?.name))
      .map(tag => {
        const name = tag.name.trim();
        return { name, color: colorMap.get(toAsciiLowerCase(name)) ?? tag.color };
      });
  }
  return next;
}

function toExportHistoryEntry(entry, fallbackClosedAt, colorMap) {
  const archiveId = nonEmptyString(entry.archive_id);
  const request = cloneRequestWithTags(entry.request, colorMap);
  const staleJson = entry.incomplete_parts?.includes?.('json') && request?.body_format !== 'json';
  return {
    uuid: nonEmptyString(entry.uuid) ?? nonEmptyString(entry.history_id) ?? crypto.randomUUID(),
    id: isValidTabId(entry.id) ? entry.id : 0,
    name: entry.name === undefined ? null : entry.name,
    color: Number.isInteger(entry.color) && entry.color >= 0 ? entry.color : 0,
    ...(archiveId !== undefined && { archive_id: archiveId }),
    closed_at: Number.isFinite(entry.closed_at) ? entry.closed_at : fallbackClosedAt,
    request,
    json_body: !staleJson && typeof entry.json_body === 'string' ? entry.json_body : '',
    ...(entry.attachment != null && { attachment: structuredClone(entry.attachment) }),
  };
}

function uniqueBy(items, key) {
  const seen = new Set();
  return items.filter(item => !seen.has(key(item)) && seen.add(key(item)));
}

export function exportFileName(prefix = 'http-client-export', now = new Date()) {
  const pad = (value, length = 2) => String(value).padStart(length, '0');
  return `${prefix}-${pad(now.getFullYear(), 4)}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}.json`;
}

// Builds the export file from entries whose attachments are already data URLs.
export function buildExportPayload({
  includeHistory,
  includeArchive,
  storedHistory = [],
  archived = [],
  tagColors = null,
  now = Date.now(),
}) {
  invalid(!includeHistory && !includeArchive, 'Select at least one collection to export.');
  const colorMap = toTagColorMap(tagColors);
  const exportedAt = new Date(now).toISOString();
  return {
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    exported_at: exportedAt,
    ...(includeHistory && {
      history: uniqueBy(storedHistory.map(entry => toExportHistoryEntry(entry, now, colorMap)), entry => entry.uuid),
    }),
    ...(includeArchive && {
      archive: uniqueBy(archived.map(entry => ({
        uuid: nonEmptyString(entry.uuid) ?? nonEmptyString(entry.id) ?? crypto.randomUUID(),
        archived_at: nonEmptyString(entry.archived_at) ?? exportedAt,
        request: cloneRequestWithTags(entry.request, colorMap),
      })), entry => entry.uuid),
    }),
  };
}

const hasArchivedAttachment = request => request?.body_format === 'binary' && request.body != null && request.body !== '';

export async function exportEntriesToPayload({
  includeHistory,
  includeArchive,
  storedHistory = [],
  archived = [],
  tagColors = null,
  now = Date.now(),
}) {
  invalid(!includeHistory && !includeArchive, 'Select at least one collection to export.');
  const [history, archive] = await Promise.all([
    Promise.all((includeHistory ? storedHistory : []).map(async entry => (
      entry?.attachment == null ? entry : { ...entry, attachment: await attachmentToDataUrl(entry.attachment) }
    ))),
    Promise.all((includeArchive ? archived : []).map(async entry => (
      hasArchivedAttachment(entry?.request)
        ? { ...entry, request: { ...entry.request, body: await attachmentToDataUrl(entry.request.body) } }
        : entry
    ))),
  ]);
  return buildExportPayload({ includeHistory, includeArchive, storedHistory: history, archived: archive, tagColors, now });
}

// --- Import validation ------------------------------------------------------------------------

function validateTimestamp(value, label) {
  if (isNullish(value)) return undefined;
  const validEpoch = epoch => Number.isInteger(epoch) && epoch >= 0 && epoch <= MAX_DATE_MS;
  if (typeof value === 'number') {
    invalid(!validEpoch(value), `Invalid ${label} timestamp.`);
    return value;
  }
  invalid(!isPlainObject(value) || !validEpoch(value.epoch_ms), `Invalid ${label} timestamp.`);
  const { epoch_ms, utc_offset_minutes } = value;
  invalid(
    !Number.isInteger(utc_offset_minutes) || utc_offset_minutes < -1440 || utc_offset_minutes > 1440,
    `Invalid ${label} timezone offset.`,
  );
  return { epoch_ms, utc_offset_minutes };
}

function validateAttachment(attachment, context) {
  invalid(!isPlainObject(attachment) || typeof attachment.name !== 'string' || !attachment.name,
    `Invalid binary attachment in ${context}.`);
  invalid(attachment.type !== undefined && typeof attachment.type !== 'string',
    `Invalid binary attachment media type in ${context}.`);
  invalid(attachment.last_modified !== undefined && !Number.isFinite(attachment.last_modified),
    `Invalid binary attachment timestamp in ${context}.`);
  const match = typeof attachment.data === 'string' ? BASE64_DATA_URL_RE.exec(attachment.data) : null;
  try {
    atob(match[1]);
  } catch {
    throw new Error(`Invalid binary attachment payload in ${context}.`);
  }
  return {
    name: attachment.name,
    type: attachment.type ?? '',
    ...(attachment.last_modified !== undefined && { last_modified: attachment.last_modified }),
    data: attachment.data,
  };
}

function validateSavedFields(fields, label, context) {
  if (fields === undefined) return [];
  invalid(!Array.isArray(fields), `Invalid ${label} in ${context}.`);
  return fields.map(field => {
    invalid(
      !isPlainObject(field) || typeof field.key !== 'string' || typeof field.value !== 'string'
      || (field.has_value !== undefined && typeof field.has_value !== 'boolean')
      || (field.enabled !== undefined && typeof field.enabled !== 'boolean'),
      `Invalid field row in ${label} (${context}).`,
    );
    return {
      key: field.key,
      value: field.value,
      ...(field.has_value !== undefined && { has_value: field.has_value }),
      ...(field.enabled !== undefined && { enabled: field.enabled }),
    };
  });
}

function validateSavedHeaders(headers, context) {
  invalid(!isPlainObject(headers) || !Array.isArray(headers.rows) || !Array.isArray(headers.dismissed),
    `Invalid headers in ${context}.`);
  const rows = headers.rows.map(row => {
    invalid(
      !isPlainObject(row)
      || typeof row.name !== 'string'
      || typeof row.value !== 'string'
      || (!isNullish(row.default_index) && !isU32(row.default_index))
      || typeof row.inherited !== 'boolean'
      || (row.enabled !== undefined && typeof row.enabled !== 'boolean'),
      `Invalid header row in ${context}.`,
    );
    return {
      name: row.name,
      value: row.value,
      default_index: row.default_index ?? null,
      inherited: row.inherited,
      ...(row.enabled !== undefined && { enabled: row.enabled }),
    };
  });
  const dismissed = headers.dismissed.map(index => {
    invalid(!isU32(index), `Invalid dismissed header index in ${context}.`);
    return index;
  });
  return { rows, dismissed };
}

function validateUuid(value, message) {
  const trimmed = nonEmptyString(value);
  invalid(!trimmed || !UUID_RE.test(trimmed), message);
  return trimmed.toLowerCase();
}

function normalizeOptionalUuid(explicitValue, fallbackValue, context) {
  if (explicitValue !== undefined) return validateUuid(explicitValue, `Invalid UUID in ${context}.`);
  if (fallbackValue !== undefined) return validateUuid(fallbackValue, `Invalid ID in ${context}.`);
  return crypto.randomUUID();
}

// Validates the fields history and archived requests share, returning them as optional spreads.
function validateRequestBase(req, context) {
  invalid(!isPlainObject(req), `Missing request data in ${context}.`);
  invalid(!VALID_METHODS.has(req.method), `Invalid HTTP method in ${context}.`);
  invalid(typeof req.url !== 'string', `Invalid URL in ${context}.`);
  return req;
}

function validateRequestOptions(req, context) {
  const optionalBool = name => {
    invalid(!isNullish(req[name]) && typeof req[name] !== 'boolean', `Invalid ${name} in ${context}.`);
    return isNullish(req[name]) ? {} : { [name]: req[name] };
  };
  const createdAt = validateTimestamp(req.created_at, `creation (${context})`);
  const lastRunAt = validateTimestamp(req.last_run_at, `last run (${context})`);
  invalid(req.tags !== undefined && !Array.isArray(req.tags), `Invalid tags in ${context}.`);
  const tags = (req.tags ?? []).map(tag => {
    const name = typeof tag?.name === 'string' ? tag.name.trim() : '';
    const color = typeof tag?.color === 'string' ? tag.color.trim() : '';
    invalid(!isPlainObject(tag) || !name || !color, `Invalid tag entry in ${context}.`);
    return { name, color };
  });
  return {
    convert: optionalBool('convert_json_on_send'),
    minimize: optionalBool('minimize_json_on_send'),
    dates: {
      ...(createdAt !== undefined && { created_at: createdAt }),
      ...(lastRunAt !== undefined && { last_run_at: lastRunAt }),
    },
    tags: tags.length > 0 ? { tags } : {},
  };
}

function normalizeHistoryEntry(entry, index, now) {
  const context = `history entry #${index + 1}`;
  invalid(!isPlainObject(entry), `Invalid ${context}.`);
  const uuid = normalizeOptionalUuid(entry.uuid, entry.history_id, context);
  const id = entry.id === undefined ? 0 : entry.id;
  invalid(!isValidTabId(id), `Invalid tab ID in ${context}.`);
  invalid(!isNullish(entry.name) && typeof entry.name !== 'string', `Invalid name in ${context}.`);
  const color = entry.color === undefined ? 0 : entry.color;
  invalid(!isU32(color), `Invalid tab color in ${context}.`);
  const archiveId = isNullish(entry.archive_id)
    ? undefined
    : validateUuid(entry.archive_id, `Invalid archive link in ${context}.`);
  invalid(entry.closed_at !== undefined && (typeof entry.closed_at !== 'number' || !Number.isFinite(entry.closed_at)),
    `Invalid close timestamp in ${context}.`);

  const req = validateRequestBase(entry.request, context);
  invalid(!VALID_BODY_FORMATS.has(req.body_format), `Invalid body format in ${context}.`);
  invalid(!isNullish(req.timeout_seconds)
    && (!Number.isInteger(req.timeout_seconds) || req.timeout_seconds < 1 || req.timeout_seconds > 999),
  `Invalid timeout in ${context}.`);
  invalid(typeof req.timeout_inherited !== 'boolean'
    || typeof req.follow_redirects !== 'boolean'
    || typeof req.follow_redirects_inherited !== 'boolean', `Invalid request settings in ${context}.`);
  invalid(typeof req.url_encoded !== 'string' || typeof req.multipart !== 'string' || typeof req.text !== 'string',
    `Invalid form or text body in ${context}.`);
  const selectedPanel = req.selected_panel ?? 'body';
  invalid(!VALID_PANELS.has(selectedPanel), `Invalid selected panel in ${context}.`);
  const options = validateRequestOptions(req, context);
  invalid(!isNullish(entry.json_body) && typeof entry.json_body !== 'string', `Invalid JSON body in ${context}.`);

  return {
    uuid,
    history_id: uuid,
    id,
    name: entry.name ?? null,
    color,
    ...(archiveId !== undefined && { archive_id: archiveId }),
    closed_at: entry.closed_at ?? now,
    request: {
      ...options.dates,
      method: req.method,
      url: req.url,
      params: validateSavedFields(req.params, 'params', context),
      headers: validateSavedHeaders(req.headers, context),
      cookies: validateSavedFields(req.cookies, 'cookies', context),
      body_format: req.body_format,
      timeout_seconds: req.timeout_seconds ?? null,
      timeout_inherited: req.timeout_inherited,
      follow_redirects: req.follow_redirects,
      follow_redirects_inherited: req.follow_redirects_inherited,
      ...options.convert,
      ...options.minimize,
      ...options.tags,
      url_encoded: req.url_encoded,
      url_encoded_rows: validateSavedFields(req.url_encoded_rows, 'url_encoded_rows', context),
      multipart: req.multipart,
      multipart_rows: validateSavedFields(req.multipart_rows, 'multipart_rows', context),
      text: req.text,
      selected_panel: selectedPanel,
    },
    json_body: entry.json_body ?? '',
    ...(!isNullish(entry.attachment) && { attachment: validateAttachment(entry.attachment, context) }),
  };
}

function normalizeArchivedBody(req, context) {
  if (req.body_format === 'binary') {
    return isNullish(req.body) || req.body === '' ? '' : validateAttachment(req.body, context);
  }
  const optional = req.body_format === 'no_body';
  invalid(typeof req.body !== 'string' && !(optional && isNullish(req.body)), `Invalid request body in ${context}.`);
  return req.body ?? '';
}

function normalizeArchiveEntry(entry, index, now) {
  const context = `archived item #${index + 1}`;
  invalid(!isPlainObject(entry), `Invalid ${context}.`);
  const uuid = normalizeOptionalUuid(entry.uuid, entry.id, context);
  invalid(entry.archived_at !== undefined && !nonEmptyString(entry.archived_at),
    `Invalid archived timestamp in ${context}.`);

  const req = validateRequestBase(entry.request, context);
  invalid(typeof req.headers !== 'string', `Invalid headers in ${context}.`);
  invalid(!VALID_BODY_FORMATS.has(req.body_format), `Invalid body format in ${context}.`);
  invalid(!Number.isInteger(req.timeout_ms) || req.timeout_ms < 0 || req.timeout_ms > 999_000 || req.timeout_ms % 1000 !== 0,
    `Invalid timeout in ${context}.`);
  invalid(typeof req.follow_redirects !== 'boolean', `Invalid redirect setting in ${context}.`);
  invalid(!isNullish(req.name) && typeof req.name !== 'string', `Invalid name in ${context}.`);
  const options = validateRequestOptions(req, context);

  return {
    id: uuid,
    archived_at: nonEmptyString(entry.archived_at) ?? new Date(now).toISOString(),
    request: {
      method: req.method,
      url: req.url,
      headers: req.headers,
      body_format: req.body_format,
      timeout_ms: req.timeout_ms,
      follow_redirects: req.follow_redirects,
      ...options.convert,
      ...options.minimize,
      ...(!isNullish(req.name) && { name: req.name }),
      ...options.tags,
      ...options.dates,
      body: normalizeArchivedBody(req, context),
    },
  };
}

export function parseImportPayload(rawText, now = Date.now()) {
  let data;
  try {
    data = JSON.parse(rawText);
  } catch {
    throw new Error('This file isn’t valid JSON.');
  }
  invalid(!isPlainObject(data) || data.format !== EXPORT_FORMAT, 'This file isn’t an HTTP Client export.');
  invalid(data.version !== EXPORT_VERSION, 'This export version isn’t supported.');
  invalid(data.history === undefined && data.archive === undefined,
    'This export file doesn’t contain history or archived items.');
  invalid(data.history !== undefined && !Array.isArray(data.history), 'Invalid history list in export file.');
  invalid(data.archive !== undefined && !Array.isArray(data.archive), 'Invalid archive list in export file.');
  return {
    history: data.history?.map((entry, index) => normalizeHistoryEntry(entry, index, now)),
    archive: data.archive?.map((entry, index) => normalizeArchiveEntry(entry, index, now)),
  };
}

// --- Import planning and commit ---------------------------------------------------------------

function collectImportedTags(tagLists) {
  return uniqueBy(
    tagLists.flat().map(tag => ({ name: tag.name.trim(), color: tag.color })),
    tag => toAsciiLowerCase(tag.name),
  ).filter(tag => tag.name);
}

export function applyImportData({
  parsed,
  mode,
  existingHistory = [],
  existingArchive = [],
  openTabs = [],
  nextTabId = 0,
  retention,
  isolateOpenTabs = true,
  windowId = null,
  isOwnerWindowActive = null,
  now = Date.now(),
}) {
  invalid(mode !== 'add' && mode !== 'replace', `Unsupported import mode: ${mode}`);
  const replace = mode === 'replace';
  const counts = {
    has_history: parsed.history !== undefined,
    has_archive: parsed.archive !== undefined,
    added_history: 0,
    skipped_history: 0,
    pruned_history: 0,
    evicted_history: 0,
    added_archive: 0,
    skipped_archive: 0,
  };
  const importedTagLists = [];
  const rememberTags = entry => {
    if (Array.isArray(entry.request?.tags)) importedTagLists.push(entry.request.tags);
  };

  // Rows that stay open somewhere are never duplicated into history by an import.
  const openTabUuids = new Set(openTabs.map(tab => nonEmptyString(tab?.uuid)).filter(Boolean));
  if (isolateOpenTabs) {
    for (const entry of existingHistory) {
      const owner = nonEmptyString(entry?.owner_window_id);
      if (entry?.active_in_window !== true || (windowId != null && owner === windowId)) continue;
      if (typeof isOwnerWindowActive === 'function' && (!owner || !isOwnerWindowActive(owner))) continue;
      for (const id of [nonEmptyString(entry.history_id), nonEmptyString(entry.uuid)]) {
        if (id) openTabUuids.add(id);
      }
    }
  }
  const usedNumericIds = new Set(openTabs.map(tab => tab?.id).filter(isValidTabId));
  let nextNumericId = Math.max(
    Number.isInteger(nextTabId) && nextTabId >= 0 ? nextTabId : 0,
    ...Array.from(usedNumericIds, id => id + 1),
  );
  const allocateNumericId = () => {
    while (usedNumericIds.has(nextNumericId) && nextNumericId < MAX_TAB_ID) nextNumericId += 1;
    const allocated = nextNumericId;
    if (allocated < MAX_TAB_ID) {
      usedNumericIds.add(allocated);
      nextNumericId += 1;
    }
    return allocated;
  };

  let nextArchive = existingArchive;
  if (parsed.archive !== undefined) {
    const seen = new Set();
    nextArchive = replace ? [] : existingArchive.map(entry => {
      const id = nonEmptyString(entry.id) ?? nonEmptyString(entry.uuid) ?? crypto.randomUUID();
      seen.add(id);
      return { ...entry, id };
    });
    for (const item of parsed.archive) {
      if (seen.has(item.id)) {
        counts.skipped_archive += 1;
        continue;
      }
      seen.add(item.id);
      nextArchive.push({ ...withoutFields(structuredClone(item), ['revision']), revision: crypto.randomUUID() });
      counts.added_archive += 1;
      rememberTags(item);
    }
  }
  const archiveChanged = parsed.archive !== undefined && (replace || counts.added_archive > 0);

  let nextHistory = existingHistory;
  let historyChanged = false;
  let retainedImportedHistoryCount = null;
  if (parsed.history !== undefined) {
    const seen = new Set(openTabUuids);
    // Replace keeps the rows of tabs open in any live window, as Clear History does: nothing
    // recreates them until the tab runs again or closes.
    const ownOpenTabIds = new Set(openTabs.map(tab => tab?.id).filter(isValidTabId));
    const isOpenRow = entry => {
      if (entry?.active_in_window !== true) return false;
      const owner = nonEmptyString(entry.owner_window_id);
      if (windowId != null && owner === windowId) return ownOpenTabIds.has(entry.owner_tab_id);
      return owner != null && (typeof isOwnerWindowActive !== 'function' || isOwnerWindowActive(owner));
    };
    const liveArchiveIds = parsed.archive !== undefined ? new Set(nextArchive.map(entry => entry.id)) : null;
    const keptOpenRows = replace
      ? existingHistory
        .filter(isOpenRow)
        .map(entry => {
          seen.add(historyEntryId(entry));
          if (nonEmptyString(entry.uuid)) seen.add(entry.uuid.trim());
          return liveArchiveIds && entry.archive_id !== undefined && !liveArchiveIds.has(entry.archive_id)
            ? { ...withoutFields(entry, ['archive_id']), revision: crypto.randomUUID() }
            : { ...entry };
        })
      : [];
    nextHistory = replace ? keptOpenRows : existingHistory.map(entry => {
      seen.add(historyEntryId(entry));
      if (nonEmptyString(entry.uuid)) seen.add(entry.uuid.trim());
      if (!isolateOpenTabs && isValidTabId(entry.id)) {
        usedNumericIds.add(entry.id);
        nextNumericId = Math.max(nextNumericId, entry.id + 1);
      }
      return { ...entry };
    });
    const retainedBefore = !replace && retention ? pruneClosedTabs(nextHistory, retention, now) : [];
    const added = [];
    for (const item of parsed.history) {
      if (seen.has(item.uuid)) {
        counts.skipped_history += 1;
        continue;
      }
      seen.add(item.uuid);
      const committed = {
        ...withoutFields(structuredClone(item), INTERNAL_HISTORY_FIELDS),
        id: allocateNumericId(),
        uuid: item.uuid,
        history_id: item.uuid,
        revision: crypto.randomUUID(),
      };
      nextHistory.push(committed);
      added.push(committed);
    }
    counts.added_history = added.length;
    historyChanged = replace || added.length > 0;
    if (retention) {
      nextHistory = pruneClosedTabs(nextHistory, retention, now);
      const retained = new Set(nextHistory);
      counts.pruned_history = added.filter(entry => !retained.has(entry)).length;
      counts.evicted_history = retainedBefore.filter(entry => !retained.has(entry)).length;
    }
    const retainedSet = new Set(nextHistory);
    const retainedAdded = added.filter(entry => retainedSet.has(entry));
    retainedImportedHistoryCount = retainedAdded.length;
    retainedAdded.forEach(rememberTags);
  } else if (parsed.archive !== undefined && replace) {
    // Archive-only Replace unlinks history rows from archive entries that no longer exist.
    const liveArchiveIds = new Set(nextArchive.map(entry => entry.id));
    nextHistory = existingHistory.map(entry => {
      if (entry.archive_id === undefined || liveArchiveIds.has(entry.archive_id)) return entry;
      historyChanged = true;
      return { ...withoutFields(entry, ['archive_id']), revision: crypto.randomUUID() };
    });
  }

  return {
    nextArchive,
    nextHistory,
    archiveChanged,
    historyChanged,
    // File rows that survive the import; Replace previews report this, not rows kept for open tabs.
    retainedImportedHistoryCount,
    importedTags: collectImportedTags(importedTagLists),
    counts,
  };
}

export function computeImportPreview({ parsed, existingHistory = [], ...options }) {
  const replacePlan = applyImportData({ ...options, parsed, existingHistory, mode: 'replace' });
  return {
    replaceHistoryCount: parsed.history !== undefined ? replacePlan.retainedImportedHistoryCount : null,
    replaceArchiveCount: parsed.archive !== undefined ? replacePlan.nextArchive.length : null,
    addEvictedHistoryCount: parsed.history !== undefined
      ? applyImportData({ ...options, parsed: { history: parsed.history }, existingHistory, mode: 'add' })
        .counts.evicted_history
      : 0,
  };
}

export function computeCollectionFingerprints({ existingHistory = [], existingArchive = [] } = {}) {
  const fingerprint = (entries, id) => entries
    .map(entry => `${id(entry)}:${typeof entry?.revision === 'string' ? entry.revision : ''}`)
    .sort()
    .join('\n');
  return {
    historyFingerprint: fingerprint(existingHistory, historyEntryId),
    archiveFingerprint: fingerprint(existingArchive, entry => nonEmptyString(entry?.id) ?? nonEmptyString(entry?.uuid) ?? ''),
  };
}

function prepareImportForStorage(parsed) {
  return {
    history: parsed.history?.map(entry => (
      entry.attachment == null ? entry : { ...entry, attachment: dataUrlToStoredAttachment(entry.attachment) }
    )),
    archive: parsed.archive?.map(entry => (
      hasArchivedAttachment(entry.request)
        ? { ...entry, request: { ...entry.request, body: dataUrlToStoredAttachment(entry.request.body) } }
        : entry
    )),
  };
}

// Returns the preview values that changed since the dialog was shown, or null when it is still accurate.
function stalePreviewFor(mode, plan, fingerprints, expected, hasHistory, hasArchive) {
  if (mode === 'add') {
    return hasHistory && plan.counts.evicted_history !== expected.addEvictedHistoryCount
      ? { addEvictedHistoryCount: plan.counts.evicted_history }
      : null;
  }
  const current = {
    replaceHistoryCount: hasHistory ? plan.retainedImportedHistoryCount : null,
    replaceArchiveCount: hasArchive ? plan.nextArchive.length : null,
    ...fingerprints,
  };
  const fingerprintChanged = (enabled, key) => enabled && expected[key] != null && current[key] !== expected[key];
  return current.replaceHistoryCount !== expected.replaceHistoryCount
    || current.replaceArchiveCount !== expected.replaceArchiveCount
    || fingerprintChanged(hasHistory, 'historyFingerprint')
    || fingerprintChanged(hasArchive, 'archiveFingerprint')
    ? current
    : null;
}

export async function commitImportToDatabase(db, {
  parsed,
  mode,
  openTabs = [],
  nextTabId = 0,
  retention = null,
  windowId = null,
  now = Date.now(),
  expectedPreview = null,
}) {
  const prepared = prepareImportForStorage(parsed);
  const hasHistory = prepared.history !== undefined;
  const hasArchive = prepared.archive !== undefined;
  const needHistory = hasHistory || (hasArchive && mode === 'replace');
  const storeNames = [
    ...(needHistory ? [STORE_HISTORY] : []),
    ...(hasArchive ? [STORE_ARCHIVE] : []),
    ...(hasHistory ? [STORE_META] : []),
  ];
  invalid(storeNames.length === 0, 'This export file doesn’t contain history or archived items.');
  const lockedWindowIds = hasHistory ? await readLockedWindowIds() : null;
  return db.runTransaction(storeNames, 'readwrite', async stores => {
    const [existingHistory, rawArchive, metaRecords] = await Promise.all([
      needHistory ? stores.history.getAll() : [],
      hasArchive ? stores.archive.getAll() : [],
      hasHistory ? stores.meta.getAll() : [],
    ]);
    const existingArchive = sortArchiveEntries(rawArchive);
    const activeWindowIds = extractActiveWindowIdsFromMeta(metaRecords, now, lockedWindowIds);
    const plan = applyImportData({
      parsed: prepared,
      mode,
      existingHistory,
      existingArchive,
      openTabs,
      nextTabId,
      retention,
      isolateOpenTabs: true,
      windowId,
      isOwnerWindowActive: owner => activeWindowIds.has(owner),
      now,
    });
    const stalePreview = expectedPreview && stalePreviewFor(
      mode,
      plan,
      computeCollectionFingerprints({ existingHistory, existingArchive }),
      expectedPreview,
      hasHistory,
      hasArchive,
    );
    if (stalePreview) return { stalePreview, ...plan };
    let orderedArchive = existingArchive;
    if (plan.archiveChanged) {
      await stores.archive.clear();
      orderedArchive = plan.nextArchive.map((entry, index) => ({ ...entry, order: index + 1 }));
      for (const entry of orderedArchive) await stores.archive.put(entry);
    }
    if (plan.historyChanged) await syncHistoryStore(stores.history, existingHistory, plan.nextHistory);
    return { stalePreview: null, ...plan, nextArchive: sortArchiveEntries(orderedArchive) };
  });
}

// --- Search, export guards, and close-failure classification ------------------------------------

function failedCloseFor(entry, failedCloseUpdates) {
  const failure = failedCloseUpdates?.size > 0 ? failedCloseUpdates.get(historyEntryId(entry)) : null;
  if (!failure) return null;
  if (typeof failure === 'string') return { message: failure };
  return failure.closeToken == null || entry?.close_token === failure.closeToken ? failure : null;
}

export function findAffectedCloseFailure(entries, failedCloseUpdates = null) {
  for (const entry of entries) {
    const failure = failedCloseFor(entry, failedCloseUpdates);
    if (failure) return failure.message;
    if (hasCloseToken(entry)) return INCOMPLETE_HISTORY_ERROR;
    if (entry.incomplete_close === true) return RECOVERED_INCOMPLETE_HISTORY_ERROR;
    if (entry.incomplete_body === true) return INCOMPLETE_BODY_HISTORY_ERROR;
  }
  return null;
}

export function selectSearchSnapshotForExport(snapshot, rowIds = null) {
  invalid(!snapshot, 'The matching requests are no longer available to export.');
  const allowed = Array.isArray(rowIds) ? new Set(rowIds) : null;
  const keep = entries => (entries ?? []).filter(entry => !allowed || entry.rowIds.some(id => allowed.has(id)));
  const openEntries = keep(snapshot.openTabs);
  const historyEntries = keep(snapshot.history);
  const archiveEntries = keep(snapshot.archive);
  const failedCloseErrors = snapshot.failedCloseErrors;
  for (const entry of historyEntries) {
    for (const id of failedCloseErrors ? entry.rowIds : []) {
      const message = failedCloseErrors instanceof Map ? failedCloseErrors.get(id) : failedCloseErrors[id];
      invalid(message, message);
    }
    const incomplete = entry.item ? findAffectedCloseFailure([entry.item]) : null;
    invalid(incomplete, incomplete);
  }
  invalid(historyEntries.length === 0 && archiveEntries.length === 0, openEntries.length > 0
    ? 'Only saved history and archived requests can be exported.'
    : 'The matching requests are no longer available to export.');
  return {
    history: historyEntries.map(entry => entry.item),
    archive: archiveEntries.map(entry => entry.item),
    tagColors: snapshot.tagColors ?? '',
  };
}

export function selectSearchSnapshotItem(snapshot, { searchId, list, id, openTab = null }) {
  invalid(!snapshot || snapshot.searchId !== searchId, 'Search results are no longer available. Run the search again.');
  const [source, entries, rowIds] = Number.isInteger(openTab)
    ? ['open', snapshot.openTabs, [`open:${openTab}`, `history:${id}`]]
    : list === 'archive'
      ? ['archive', snapshot.archive, [`archive:${id}`]]
      : ['history', snapshot.history, [`history:${id}`]];
  const match = (entries ?? []).find(entry => rowIds.some(rowId => entry.rowIds.includes(rowId)));
  invalid(!match, 'This search result is no longer available. Run the search again.');
  return { source, item: match.item };
}

export function prepareClosedHistoryForSearch(closedEntries, failedCloseUpdates = null) {
  return closedEntries.flatMap(entry => {
    if (!hasCloseToken(entry)) return [entry];
    return failedCloseFor(entry, failedCloseUpdates) ? [{ ...entry, close_failed: true }] : [];
  });
}

export function classifyHistoryReopen(entry, failedCloseUpdates = null) {
  const isFailedClose = Boolean(failedCloseFor(entry, failedCloseUpdates));
  invalid(hasCloseToken(entry) && !isFailedClose,
    'This request is still finishing saving from a recently closed tab and cannot be reopened yet.');
  return {
    isFailedClose,
    hadIncompleteBody: entry?.incomplete_close === true || entry?.incomplete_body === true || isFailedClose,
  };
}

// --- Open-tab body snapshots --------------------------------------------------------------------

async function readJsonSnapshot(filled, documents) {
  if (documents?.ensureJsonBodySnapshot) {
    const snapshot = await documents.ensureJsonBodySnapshot(filled.json_body);
    return { body: snapshot.body, incomplete: snapshot.incomplete === true };
  }
  const hadPendingRead = Boolean(documents?.hasPendingRequestRead?.());
  const incompleteBefore = Boolean(documents?.hasRestoredIncompleteBody?.('json'));
  const body = await (documents?.ensureJsonBody?.(filled.json_body) ?? filled.json_body ?? '');
  const incompleteAfter = Boolean(documents?.hasRestoredIncompleteBody?.('json'));
  return { body, incomplete: hadPendingRead ? incompleteAfter : (incompleteBefore || incompleteAfter) };
}

// Resolves an open tab's pending body reads for search, marking only the active format as incomplete.
export async function resolveSearchTabSnapshot(filled, documents) {
  const format = filled?.request?.body_format;
  if (documents?.hasRestoredIncompleteBody?.(format)) return { ...filled, incomplete_body: true };
  let jsonBody = filled.json_body ?? '';
  let jsonIncomplete = false;
  try {
    ({ body: jsonBody, incomplete: jsonIncomplete } = await readJsonSnapshot(filled, documents));
  } catch {
    jsonIncomplete = true;
  }
  let attachment = filled.attachment;
  let binaryIncomplete = false;
  if (documents?.ensureAttachment) {
    try {
      attachment = await documents.ensureAttachment();
    } catch {
      attachment = undefined;
      binaryIncomplete = true;
    }
  }
  if (documents?.hasPendingRequestRead?.() || documents?.hasRestoredIncompleteBody?.('json')) jsonIncomplete = true;
  if ((documents?.hasBinaryFile?.() && !attachment) || documents?.hasRestoredIncompleteBody?.('binary')) {
    attachment = undefined;
    binaryIncomplete = true;
  }
  const restoredIncomplete = Boolean(documents?.hasRestoredIncompleteBody?.(format));
  const activeIncomplete = restoredIncomplete || (format === 'json'
    ? jsonIncomplete
    : format === 'binary'
      ? binaryIncomplete
      : !format && (jsonIncomplete || binaryIncomplete));
  const base = withoutFields(filled, ['incomplete_body', 'incomplete_parts']);
  return {
    ...base,
    json_body: !activeIncomplete && format !== 'json' && jsonIncomplete ? '' : jsonBody,
    attachment: !activeIncomplete && format !== 'binary' && binaryIncomplete ? undefined : attachment,
    ...(activeIncomplete && { incomplete_body: true }),
  };
}

export async function ensurePendingJsonBody(getPendingRead, getBody, getFailedCloseError = () => null) {
  while (getPendingRead()) {
    await getPendingRead();
  }
  const closeError = getFailedCloseError();
  if (closeError) throw closeError;
  return getBody();
}

export async function resolveArchiveBody(request, text, documents) {
  const format = request?.body_format;
  const assertComplete = () => invalid(documents?.hasRestoredIncompleteBody?.(format), INCOMPLETE_BODY_ARCHIVE_ERROR);
  assertComplete();
  let body = text;
  if (format === 'json') {
    if (!documents?.hasPendingRequestRead?.()) {
      body = await documents.readJsonBody();
    } else if (documents.ensureJsonBodySnapshot) {
      const snapshot = await documents.ensureJsonBodySnapshot(text);
      invalid(snapshot.incomplete === true, INCOMPLETE_BODY_ARCHIVE_ERROR);
      body = snapshot.body;
    } else {
      body = await documents.ensureJsonBody(text);
    }
    invalid(documents?.hasPendingRequestRead?.(), INCOMPLETE_BODY_ARCHIVE_ERROR);
  } else if (format === 'binary' && documents?.hasBinaryFile?.()) {
    body = await documents.ensureAttachment();
    invalid(documents?.hasBinaryFile?.() && !body, INCOMPLETE_BODY_ARCHIVE_ERROR);
  }
  assertComplete();
  return body;
}

export async function resolvePendingClosePatch({
  needsJson = false,
  needsBinary = false,
  restoredParts = { json: false, binary: false },
  fallbackJsonBody = '',
  ensureJsonBody,
  ensureAttachment,
}) {
  const restored = normalizeIncompleteParts(restoredParts);
  const [jsonOutcome, binaryOutcome] = await Promise.allSettled([
    needsJson ? Promise.resolve().then(() => ensureJsonBody(fallbackJsonBody)) : undefined,
    needsBinary ? Promise.resolve().then(() => ensureAttachment()) : undefined,
  ]);
  const patch = {};
  const errors = [];
  const jsonFailed = needsJson && jsonOutcome.status !== 'fulfilled';
  const binaryFailed = needsBinary && !(binaryOutcome.status === 'fulfilled' && binaryOutcome.value);
  if (needsJson && !jsonFailed) patch.json_body = jsonOutcome.value;
  if (jsonFailed) errors.push(jsonOutcome.reason);
  if (needsBinary && !binaryFailed) patch.attachment = binaryOutcome.value;
  if (binaryFailed) {
    errors.push(binaryOutcome.status === 'rejected'
      ? binaryOutcome.reason
      : new Error('Could not encode request attachment.'));
  }
  const remainingParts = incompletePartsList({
    json: jsonFailed || (!needsJson && restored.json),
    binary: binaryFailed || (!needsBinary && restored.binary),
  });
  return { patch, remainingParts, jsonFailed, binaryFailed, errors };
}

// Tracks which restored body parts are missing. A Revert reload restores the original JSON guard
// until the reload either installs (keeping it) or fails (dropping back to the edited state).
export function createIncompleteBodyTracker(onChange = () => {}) {
  let jsonIncomplete = false;
  let originalJsonIncomplete = false;
  let binaryIncomplete = false;
  let loadMode = null;
  const effectiveJson = () => jsonIncomplete || (loadMode === 'revert' && originalJsonIncomplete);
  const track = (update, notify = true) => {
    const before = [effectiveJson(), binaryIncomplete];
    update();
    if (notify && (effectiveJson() !== before[0] || binaryIncomplete !== before[1])) onChange();
  };
  return {
    markIncomplete(parts = { json: true }) {
      const normalized = normalizeIncompleteParts(parts);
      if (normalized.json) {
        jsonIncomplete = true;
        originalJsonIncomplete = true;
        loadMode = null;
      }
      if (normalized.binary) binaryIncomplete = true;
    },
    parts: () => ({ json: effectiveJson(), binary: binaryIncomplete }),
    isJsonIncomplete: () => effectiveJson(),
    isBinaryIncomplete: () => binaryIncomplete,
    isOriginalIncomplete: () => originalJsonIncomplete,
    isIncomplete: (bodyFormat = null) => {
      if (bodyFormat === 'json') return effectiveJson();
      if (bodyFormat === 'binary') return binaryIncomplete;
      if (typeof bodyFormat === 'string' && bodyFormat.length > 0) return false;
      return effectiveJson() || binaryIncomplete;
    },
    clearJson(notify = false) {
      track(() => {
        loadMode = null;
        jsonIncomplete = false;
      }, notify);
    },
    clear(notify = false) {
      this.clearJson(notify);
    },
    clearBinary(notify = false) {
      track(() => { binaryIncomplete = false; }, notify);
    },
    beginLoad({ clearIncomplete = true, revert = false } = {}) {
      track(() => { loadMode = revert ? 'revert' : (clearIncomplete ? 'clear' : 'preserve'); });
    },
    finishLoad(installed) {
      track(() => {
        if (installed && loadMode === 'clear') {
          originalJsonIncomplete = false;
          jsonIncomplete = false;
        } else if (installed && loadMode === 'revert') {
          jsonIncomplete = originalJsonIncomplete;
        }
        loadMode = null;
      });
    },
    failLoad() {
      track(() => { loadMode = null; });
    },
  };
}

// --- Import dialog session and cross-tab transfer lock ------------------------------------------

export function createPendingImportController() {
  let current = null;
  let requestId = 0;
  let activeApply = null;
  return {
    isApplying: () => activeApply !== null,
    beginSelection() {
      if (activeApply !== null) return null;
      requestId += 1;
      current = null;
      return requestId;
    },
    isCurrentSelection(id) {
      return activeApply === null && id === requestId;
    },
    setReady(id, value) {
      if (!this.isCurrentSelection(id)) return false;
      current = { ...value, requestId: id };
      return true;
    },
    setFailed(id) {
      if (!this.isCurrentSelection(id)) return false;
      current = null;
      return true;
    },
    cancel() {
      requestId += 1;
      current = null;
      activeApply = null;
    },
    // A page entering the bfcache drops a queued apply, but never one whose commit already started.
    suspendActiveApply() {
      if (activeApply?.commitStarted) return null;
      requestId += 1;
      const suspended = activeApply;
      activeApply = null;
      return suspended;
    },
    beginApply(mode = 'add') {
      if (activeApply !== null || !current) return null;
      requestId += 1;
      current.requestId = requestId;
      activeApply = { pending: current, applyRequestId: requestId, mode, commitStarted: false };
      return activeApply;
    },
    markCommitStarted(token) {
      if (!this.isCurrentApply(token)) return false;
      token.commitStarted = true;
      return true;
    },
    isCurrentApply(token) {
      return Boolean(
        token
        && activeApply === token
        && current === token.pending
        && current.requestId === token.applyRequestId
        && requestId === token.applyRequestId,
      );
    },
    finishApply(token, clearPending = false) {
      if (!token || activeApply !== token) return;
      if (clearPending && current === token.pending) current = null;
      activeApply = null;
    },
  };
}

const normalizeTransferKind = kind => (kind === 'import' || kind === 'export' ? kind : 'transfer');

// Serializes imports and exports across tabs with Web Locks: holders take the main lock plus a
// kind-tagged lock, and waiting tabs learn the kind from lock state or a BroadcastChannel hint.
export function createTransferLockCoordinator({
  locks = globalThis.navigator?.locks ?? null,
  windowId = null,
  postMessage = null,
  onRemoteBusyChange = () => {},
} = {}) {
  const hasWebLocks = typeof locks?.request === 'function' && typeof locks?.query === 'function';
  let localCount = 0;
  let localKind = null;
  let remoteKind = null;
  let lastBroadcastKind = null;
  let waitingForRelease = false;
  let disposed = false;

  const setRemoteBusy = nextKind => {
    if (nextKind === remoteKind) return;
    remoteKind = nextKind;
    onRemoteBusyChange(nextKind);
  };

  const emitBroadcast = kind => {
    try {
      postMessage?.({ type: 'transfer-state', sender: windowId, active: kind !== null, kind });
    } catch {
      // Best-effort cross-window notification only.
    }
  };

  const syncRemoteState = async () => {
    if (disposed || localCount > 0 || !hasWebLocks) {
      setRemoteBusy(null);
      return null;
    }
    let snapshot;
    try {
      snapshot = await locks.query();
    } catch {
      return remoteKind;
    }
    if (disposed || localCount > 0) {
      setRemoteBusy(null);
      return null;
    }
    const held = new Set((Array.isArray(snapshot?.held) ? snapshot.held : []).map(entry => entry?.name));
    if (!held.has(TRANSFER_LOCK_NAME)) {
      lastBroadcastKind = null;
      setRemoteBusy(null);
      return null;
    }
    const detectedKind = held.has(TRANSFER_LOCK_IMPORT_NAME)
      ? 'import'
      : held.has(TRANSFER_LOCK_EXPORT_NAME) ? 'export' : (lastBroadcastKind ?? 'transfer');
    setRemoteBusy(detectedKind);
    if (!waitingForRelease) {
      waitingForRelease = true;
      void locks.request(TRANSFER_LOCK_NAME, { mode: 'shared' }, () => {}).catch(() => {}).finally(() => {
        waitingForRelease = false;
        void syncRemoteState();
      });
    }
    return detectedKind;
  };

  const runLocally = async (kind, work) => {
    localCount += 1;
    localKind = kind;
    try {
      return await work();
    } finally {
      localCount -= 1;
      if (localCount === 0) localKind = null;
    }
  };

  const runExclusive = async (kind, work) => {
    const normalized = normalizeTransferKind(kind);
    invalid(localCount > 0, TRANSFER_BUSY_ERROR);
    if (!hasWebLocks) return runLocally(normalized, work);
    const requireLock = lock => {
      if (lock) return;
      void syncRemoteState();
      throw new Error(TRANSFER_BUSY_ERROR);
    };
    const tagLock = normalized === 'import' ? TRANSFER_LOCK_IMPORT_NAME : TRANSFER_LOCK_EXPORT_NAME;
    return locks.request(TRANSFER_LOCK_NAME, { ifAvailable: true }, async lock => {
      requireLock(lock);
      return locks.request(tagLock, { ifAvailable: true }, async tag => {
        requireLock(tag);
        try {
          return await runLocally(normalized, () => {
            lastBroadcastKind = null;
            setRemoteBusy(null);
            emitBroadcast(normalized);
            return work();
          });
        } finally {
          if (localCount === 0) emitBroadcast(null);
        }
      });
    });
  };

  const handleBroadcastMessage = data => {
    if (!hasWebLocks || disposed || data?.type !== 'transfer-state' || localCount > 0) return;
    if (windowId != null && data.sender === windowId) return;
    lastBroadcastKind = data.active ? normalizeTransferKind(data.kind) : null;
    if (lastBroadcastKind) setRemoteBusy(lastBroadcastKind);
    void syncRemoteState();
  };

  return {
    isLocallyActive: () => localCount > 0,
    localKind: () => localKind,
    remoteKind: () => remoteKind,
    runExclusive,
    syncRemoteState,
    handleBroadcastMessage,
    dispose() {
      disposed = true;
    },
  };
}
