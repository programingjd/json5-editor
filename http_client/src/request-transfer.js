import { attachmentToDataUrl, dataUrlToStoredAttachment, sortArchiveEntries } from './request-archive.js';
import { STORE_ARCHIVE, STORE_HISTORY, STORE_META } from './request-db.js';
import {
  extractActiveWindowIdsFromMeta, historyEntryId, incompletePartsList,
  normalizeIncompleteParts, pruneClosedTabs, syncHistoryStore,
} from './request-history.js';

export const EXPORT_FORMAT = 'gpui-http-client-export';
export const EXPORT_VERSION = 1;
export const INCOMPLETE_HISTORY_ERROR = 'A recently closed request did not finish saving its body or attachment.';
export const RECOVERED_INCOMPLETE_HISTORY_ERROR = 'A closed request in history did not finish saving its body or attachment before its window closed. Delete it from history, or reopen it and replace or clear its body before exporting.';
export const INCOMPLETE_BODY_HISTORY_ERROR = 'A request in history has not finished saving its body or attachment. Wait for it to finish, delete it from history, or replace or clear its body before exporting.';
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

function isPlainObject(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function nonEmptyString(value) {
  if (typeof value !== 'string') return undefined;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : undefined;
}

function toAsciiLowerCase(value) {
  return value.replace(/[A-Z]/g, ch => String.fromCharCode(ch.charCodeAt(0) + 32));
}

function toTagColorMap(tagColors) {
  const map = new Map();
  if (!tagColors) return map;
  if (tagColors instanceof Map) {
    for (const [name, color] of tagColors.entries()) {
      const key = nonEmptyString(name);
      const val = nonEmptyString(color);
      const folded = key ? toAsciiLowerCase(key) : null;
      if (folded && val && !map.has(folded)) map.set(folded, val);
    }
    return map;
  }
  let list = tagColors;
  if (typeof tagColors === 'string') {
    if (!tagColors.trim()) return map;
    try {
      list = JSON.parse(tagColors);
    } catch {
      return map;
    }
  }
  if (Array.isArray(list)) {
    for (const tag of list) {
      const key = nonEmptyString(tag?.name);
      const val = nonEmptyString(tag?.color);
      const folded = key ? toAsciiLowerCase(key) : null;
      if (folded && val && !map.has(folded)) map.set(folded, val);
    }
  }
  return map;
}

function syncTagList(tags, colorMap) {
  if (!Array.isArray(tags) || tags.length === 0) return [];
  return tags
    .filter(tag => nonEmptyString(tag?.name))
    .map(tag => {
      const name = tag.name.trim();
      const color = colorMap.get(toAsciiLowerCase(name)) ?? tag.color;
      return { name, color };
    });
}

function cloneRequestWithTags(request, colorMap) {
  if (!isPlainObject(request)) return request;
  const next = structuredClone(request);
  if (Array.isArray(next.tags) && next.tags.length > 0) {
    next.tags = syncTagList(next.tags, colorMap);
  }
  return next;
}

function normalizeNumericId(value) {
  return Number.isInteger(value) && value >= 0 && value < MAX_TAB_ID ? value : 0;
}

function stripAttachmentIfEmpty(attachment) {
  return attachment == null ? {} : { attachment: structuredClone(attachment) };
}

function toExportHistoryEntry(entry, fallbackClosedAt, colorMap) {
  const uuid = nonEmptyString(entry.uuid) ?? nonEmptyString(entry.history_id) ?? crypto.randomUUID();
  const id = normalizeNumericId(entry.id);
  const name = entry.name === undefined ? null : entry.name;
  const color = Number.isInteger(entry.color) && entry.color >= 0 ? entry.color : 0;
  const archiveId = nonEmptyString(entry.archive_id);
  const closedAt = Number.isFinite(entry.closed_at) ? entry.closed_at : fallbackClosedAt;
  const request = cloneRequestWithTags(entry.request, colorMap);
  const hasIncompleteJson = Array.isArray(entry.incomplete_parts) && entry.incomplete_parts.includes('json');
  const jsonBody = hasIncompleteJson && request?.body_format !== 'json'
    ? ''
    : (typeof entry.json_body === 'string' ? entry.json_body : '');
  return {
    uuid,
    id,
    name,
    color,
    ...(archiveId !== undefined && { archive_id: archiveId }),
    closed_at: closedAt,
    request,
    json_body: jsonBody,
    ...stripAttachmentIfEmpty(entry.attachment),
  };
}

export function exportFileName(prefix = 'http-client-export', now = new Date()) {
  const year = String(now.getFullYear()).padStart(4, '0');
  const month = String(now.getMonth() + 1).padStart(2, '0');
  const day = String(now.getDate()).padStart(2, '0');
  return `${prefix}-${year}-${month}-${day}.json`;
}

export function buildExportPayload({
  includeHistory,
  includeArchive,
  openTabs = [],
  storedHistory = [],
  archived = [],
  retention = null,
  pruneHistory = true,
  tagColors = null,
  now = Date.now(),
}) {
  if (!includeHistory && !includeArchive) {
    throw new Error('Select at least one collection to export.');
  }
  const colorMap = toTagColorMap(tagColors);
  const payload = {
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    exported_at: new Date(now).toISOString(),
  };

  if (includeHistory) {
    const seen = new Set();
    const history = [];
    const candidateStored = pruneHistory && retention
      ? pruneClosedTabs(storedHistory, retention, now)
      : storedHistory;

    for (const tab of openTabs) {
      const exported = toExportHistoryEntry(tab, now, colorMap);
      if (seen.has(exported.uuid)) continue;
      seen.add(exported.uuid);
      history.push(exported);
    }
    for (const entry of candidateStored) {
      const exported = toExportHistoryEntry(entry, now, colorMap);
      if (seen.has(exported.uuid)) continue;
      seen.add(exported.uuid);
      history.push(exported);
    }
    payload.history = history;
  }

  if (includeArchive) {
    const seen = new Set();
    const archive = [];
    const fallbackArchivedAt = new Date(now).toISOString();
    for (const entry of archived) {
      const uuid = nonEmptyString(entry.uuid) ?? nonEmptyString(entry.id) ?? crypto.randomUUID();
      if (seen.has(uuid)) continue;
      seen.add(uuid);
      archive.push({
        uuid,
        archived_at: nonEmptyString(entry.archived_at) ?? fallbackArchivedAt,
        request: cloneRequestWithTags(entry.request, colorMap),
      });
    }
    payload.archive = archive;
  }

  return payload;
}

function validateTimestamp(value, label) {
  if (value === undefined || value === null) return undefined;
  if (typeof value === 'number') {
    if (!Number.isInteger(value) || value < 0 || value > MAX_DATE_MS) {
      throw new Error(`Invalid ${label} timestamp.`);
    }
    return value;
  }
  if (isPlainObject(value)) {
    const { epoch_ms, utc_offset_minutes } = value;
    if (!Number.isInteger(epoch_ms) || epoch_ms < 0 || epoch_ms > MAX_DATE_MS) {
      throw new Error(`Invalid ${label} timestamp.`);
    }
    if (!Number.isInteger(utc_offset_minutes) || utc_offset_minutes < -1440 || utc_offset_minutes > 1440) {
      throw new Error(`Invalid ${label} timezone offset.`);
    }
    return { epoch_ms, utc_offset_minutes };
  }
  throw new Error(`Invalid ${label} timestamp.`);
}

function validateTags(tags, context) {
  if (tags === undefined) return [];
  if (!Array.isArray(tags)) throw new Error(`Invalid tags in ${context}.`);
  return tags.map(tag => {
    if (!isPlainObject(tag) || typeof tag.name !== 'string' || typeof tag.color !== 'string') {
      throw new Error(`Invalid tag entry in ${context}.`);
    }
    const name = tag.name.trim();
    const color = tag.color.trim();
    if (!name || !color) {
      throw new Error(`Invalid tag entry in ${context}.`);
    }
    return { name, color };
  });
}

function validateOptionalBool(value, label, context) {
  if (value === undefined || value === null) return undefined;
  if (typeof value !== 'boolean') {
    throw new Error(`Invalid ${label} in ${context}.`);
  }
  return value;
}

function validateAttachment(attachment, context) {
  if (!isPlainObject(attachment) || typeof attachment.name !== 'string' || !attachment.name) {
    throw new Error(`Invalid binary attachment in ${context}.`);
  }
  if (attachment.type !== undefined && typeof attachment.type !== 'string') {
    throw new Error(`Invalid binary attachment media type in ${context}.`);
  }
  if (attachment.last_modified !== undefined && !Number.isFinite(attachment.last_modified)) {
    throw new Error(`Invalid binary attachment timestamp in ${context}.`);
  }
  if (typeof attachment.data !== 'string') {
    throw new Error(`Invalid binary attachment payload in ${context}.`);
  }
  const match = BASE64_DATA_URL_RE.exec(attachment.data);
  if (!match) {
    throw new Error(`Invalid binary attachment payload in ${context}.`);
  }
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
  if (!Array.isArray(fields)) throw new Error(`Invalid ${label} in ${context}.`);
  return fields.map(field => {
    if (!isPlainObject(field) || typeof field.key !== 'string' || typeof field.value !== 'string') {
      throw new Error(`Invalid field row in ${label} (${context}).`);
    }
    if (field.has_value !== undefined && typeof field.has_value !== 'boolean') {
      throw new Error(`Invalid field row in ${label} (${context}).`);
    }
    if (field.enabled !== undefined && typeof field.enabled !== 'boolean') {
      throw new Error(`Invalid field row in ${label} (${context}).`);
    }
    return {
      key: field.key,
      value: field.value,
      ...(field.has_value !== undefined && { has_value: field.has_value }),
      ...(field.enabled !== undefined && { enabled: field.enabled }),
    };
  });
}

function validateSavedHeaders(headers, context) {
  if (!isPlainObject(headers) || !Array.isArray(headers.rows) || !Array.isArray(headers.dismissed)) {
    throw new Error(`Invalid headers in ${context}.`);
  }
  const rows = headers.rows.map(row => {
    if (
      !isPlainObject(row)
      || typeof row.name !== 'string'
      || typeof row.value !== 'string'
      || (row.default_index !== undefined
        && row.default_index !== null
        && (!Number.isInteger(row.default_index) || row.default_index < 0 || row.default_index > MAX_U32))
      || typeof row.inherited !== 'boolean'
      || (row.enabled !== undefined && typeof row.enabled !== 'boolean')
    ) {
      throw new Error(`Invalid header row in ${context}.`);
    }
    return {
      name: row.name,
      value: row.value,
      default_index: row.default_index ?? null,
      inherited: row.inherited,
      ...(row.enabled !== undefined && { enabled: row.enabled }),
    };
  });
  const dismissed = headers.dismissed.map(index => {
    if (!Number.isInteger(index) || index < 0 || index > MAX_U32) {
      throw new Error(`Invalid dismissed header index in ${context}.`);
    }
    return index;
  });
  return { rows, dismissed };
}

function normalizeOptionalUuid(explicitValue, fallbackValue, context) {
  if (explicitValue !== undefined) {
    const trimmed = nonEmptyString(explicitValue);
    if (!trimmed || !UUID_RE.test(trimmed)) throw new Error(`Invalid UUID in ${context}.`);
    return trimmed.toLowerCase();
  }
  if (fallbackValue !== undefined) {
    const trimmed = nonEmptyString(fallbackValue);
    if (!trimmed || !UUID_RE.test(trimmed)) throw new Error(`Invalid ID in ${context}.`);
    return trimmed.toLowerCase();
  }
  return crypto.randomUUID();
}

function normalizeHistoryEntry(entry, index, now) {
  const context = `history entry #${index + 1}`;
  if (!isPlainObject(entry)) throw new Error(`Invalid ${context}.`);
  const uuid = normalizeOptionalUuid(entry.uuid, entry.history_id, context);
  const id = entry.id === undefined ? 0 : entry.id;
  if (!Number.isInteger(id) || id < 0 || id >= MAX_TAB_ID) {
    throw new Error(`Invalid tab ID in ${context}.`);
  }
  if (entry.name !== undefined && entry.name !== null && typeof entry.name !== 'string') {
    throw new Error(`Invalid name in ${context}.`);
  }
  const color = entry.color === undefined ? 0 : entry.color;
  if (!Number.isInteger(color) || color < 0 || color > MAX_U32) {
    throw new Error(`Invalid tab color in ${context}.`);
  }
  let archiveId;
  if (entry.archive_id !== undefined && entry.archive_id !== null) {
    const trimmed = nonEmptyString(entry.archive_id);
    if (!trimmed || !UUID_RE.test(trimmed)) {
      throw new Error(`Invalid archive link in ${context}.`);
    }
    archiveId = trimmed.toLowerCase();
  }
  let closedAt = now;
  if (entry.closed_at !== undefined) {
    if (typeof entry.closed_at !== 'number' || !Number.isFinite(entry.closed_at)) {
      throw new Error(`Invalid close timestamp in ${context}.`);
    }
    closedAt = entry.closed_at;
  }

  const req = entry.request;
  if (!isPlainObject(req)) throw new Error(`Missing request data in ${context}.`);
  if (!VALID_METHODS.has(req.method)) throw new Error(`Invalid HTTP method in ${context}.`);
  if (typeof req.url !== 'string') throw new Error(`Invalid URL in ${context}.`);
  if (!VALID_BODY_FORMATS.has(req.body_format)) throw new Error(`Invalid body format in ${context}.`);
  if (req.timeout_seconds !== undefined && req.timeout_seconds !== null
    && (!Number.isInteger(req.timeout_seconds) || req.timeout_seconds < 1 || req.timeout_seconds > 999)) {
    throw new Error(`Invalid timeout in ${context}.`);
  }
  if (typeof req.timeout_inherited !== 'boolean'
    || typeof req.follow_redirects !== 'boolean'
    || typeof req.follow_redirects_inherited !== 'boolean') {
    throw new Error(`Invalid request settings in ${context}.`);
  }
  if (typeof req.url_encoded !== 'string' || typeof req.multipart !== 'string' || typeof req.text !== 'string') {
    throw new Error(`Invalid form or text body in ${context}.`);
  }
  const selectedPanel = req.selected_panel ?? 'body';
  if (!VALID_PANELS.has(selectedPanel)) {
    throw new Error(`Invalid selected panel in ${context}.`);
  }

  const createdAt = validateTimestamp(req.created_at, `creation (${context})`);
  const lastRunAt = validateTimestamp(req.last_run_at, `last run (${context})`);
  const convertJson = validateOptionalBool(req.convert_json_on_send, 'convert_json_on_send', context);
  const minimizeJson = validateOptionalBool(req.minimize_json_on_send, 'minimize_json_on_send', context);
  const tags = validateTags(req.tags, context);

  if (entry.json_body !== undefined && entry.json_body !== null && typeof entry.json_body !== 'string') {
    throw new Error(`Invalid JSON body in ${context}.`);
  }
  const jsonBody = entry.json_body ?? '';
  const attachment = entry.attachment === undefined || entry.attachment === null
    ? undefined
    : validateAttachment(entry.attachment, context);

  return {
    uuid,
    history_id: uuid,
    id,
    name: entry.name ?? null,
    color,
    ...(archiveId !== undefined && { archive_id: archiveId }),
    closed_at: closedAt,
    request: {
      ...(createdAt !== undefined && { created_at: createdAt }),
      ...(lastRunAt !== undefined && { last_run_at: lastRunAt }),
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
      ...(convertJson !== undefined && { convert_json_on_send: convertJson }),
      ...(minimizeJson !== undefined && { minimize_json_on_send: minimizeJson }),
      ...(tags.length > 0 && { tags }),
      url_encoded: req.url_encoded,
      url_encoded_rows: validateSavedFields(req.url_encoded_rows, 'url_encoded_rows', context),
      multipart: req.multipart,
      multipart_rows: validateSavedFields(req.multipart_rows, 'multipart_rows', context),
      text: req.text,
      selected_panel: selectedPanel,
    },
    json_body: jsonBody,
    ...(attachment !== undefined && { attachment }),
  };
}

function normalizeArchiveEntry(entry, index, now) {
  const context = `archived item #${index + 1}`;
  if (!isPlainObject(entry)) throw new Error(`Invalid ${context}.`);
  const uuid = normalizeOptionalUuid(entry.uuid, entry.id, context);
  if (entry.archived_at !== undefined && !nonEmptyString(entry.archived_at)) {
    throw new Error(`Invalid archived timestamp in ${context}.`);
  }
  const archivedAt = nonEmptyString(entry.archived_at) ?? new Date(now).toISOString();

  const req = entry.request;
  if (!isPlainObject(req)) throw new Error(`Missing request data in ${context}.`);
  if (!VALID_METHODS.has(req.method)) throw new Error(`Invalid HTTP method in ${context}.`);
  if (typeof req.url !== 'string') throw new Error(`Invalid URL in ${context}.`);
  if (typeof req.headers !== 'string') throw new Error(`Invalid headers in ${context}.`);
  if (!VALID_BODY_FORMATS.has(req.body_format)) throw new Error(`Invalid body format in ${context}.`);
  if (!Number.isInteger(req.timeout_ms) || req.timeout_ms < 0 || req.timeout_ms > 999_000 || req.timeout_ms % 1000 !== 0) {
    throw new Error(`Invalid timeout in ${context}.`);
  }
  if (typeof req.follow_redirects !== 'boolean') {
    throw new Error(`Invalid redirect setting in ${context}.`);
  }
  if (req.name !== undefined && req.name !== null && typeof req.name !== 'string') {
    throw new Error(`Invalid name in ${context}.`);
  }

  const convertJson = validateOptionalBool(req.convert_json_on_send, 'convert_json_on_send', context);
  const minimizeJson = validateOptionalBool(req.minimize_json_on_send, 'minimize_json_on_send', context);
  const createdAt = validateTimestamp(req.created_at, `creation (${context})`);
  const lastRunAt = validateTimestamp(req.last_run_at, `last run (${context})`);
  const tags = validateTags(req.tags, context);

  let body;
  if (req.body_format === 'binary') {
    body = req.body === undefined || req.body === null || req.body === ''
      ? ''
      : validateAttachment(req.body, context);
  } else if (req.body_format === 'no_body') {
    if (req.body !== undefined && req.body !== null && typeof req.body !== 'string') {
      throw new Error(`Invalid request body in ${context}.`);
    }
    body = req.body ?? '';
  } else {
    if (typeof req.body !== 'string') {
      throw new Error(`Invalid request body in ${context}.`);
    }
    body = req.body;
  }

  return {
    id: uuid,
    archived_at: archivedAt,
    request: {
      method: req.method,
      url: req.url,
      headers: req.headers,
      body_format: req.body_format,
      timeout_ms: req.timeout_ms,
      follow_redirects: req.follow_redirects,
      ...(convertJson !== undefined && { convert_json_on_send: convertJson }),
      ...(minimizeJson !== undefined && { minimize_json_on_send: minimizeJson }),
      ...(req.name !== undefined && req.name !== null && { name: req.name }),
      ...(tags.length > 0 && { tags }),
      ...(createdAt !== undefined && { created_at: createdAt }),
      ...(lastRunAt !== undefined && { last_run_at: lastRunAt }),
      body,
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
  if (!isPlainObject(data) || data.format !== EXPORT_FORMAT) {
    throw new Error('This file isn’t an HTTP Client export.');
  }
  if (data.version !== EXPORT_VERSION) {
    throw new Error('This export version isn’t supported.');
  }
  const hasHistory = Object.hasOwn(data, 'history') && data.history !== undefined;
  const hasArchive = Object.hasOwn(data, 'archive') && data.archive !== undefined;
  if (!hasHistory && !hasArchive) {
    throw new Error('This export file doesn’t contain history or archived items.');
  }
  if (hasHistory && !Array.isArray(data.history)) {
    throw new Error('Invalid history list in export file.');
  }
  if (hasArchive && !Array.isArray(data.archive)) {
    throw new Error('Invalid archive list in export file.');
  }
  return {
    history: hasHistory
      ? data.history.map((entry, index) => normalizeHistoryEntry(entry, index, now))
      : undefined,
    archive: hasArchive
      ? data.archive.map((entry, index) => normalizeArchiveEntry(entry, index, now))
      : undefined,
  };
}

function allocateNumericId(usedIds, nextCandidateRef) {
  while (usedIds.has(nextCandidateRef.value) && nextCandidateRef.value < MAX_TAB_ID) {
    nextCandidateRef.value += 1;
  }
  const allocated = nextCandidateRef.value;
  if (allocated < MAX_TAB_ID) {
    usedIds.add(allocated);
    nextCandidateRef.value += 1;
  }
  return allocated;
}

function collectImportedTags(entries) {
  const tags = [];
  const seen = new Set();
  for (const tagList of entries) {
    for (const tag of tagList) {
      const trimmed = tag.name.trim();
      const key = toAsciiLowerCase(trimmed);
      if (!key || seen.has(key)) continue;
      seen.add(key);
      tags.push({ name: trimmed, color: tag.color });
    }
  }
  return tags;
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
  if (mode !== 'add' && mode !== 'replace') {
    throw new Error(`Unsupported import mode: ${mode}`);
  }

  const openTabUuids = new Set(
    openTabs.map(tab => nonEmptyString(tab?.uuid)).filter(Boolean),
  );
  if (isolateOpenTabs) {
    for (const entry of existingHistory) {
      if (entry?.active_in_window !== true) continue;
      const owner = nonEmptyString(entry.owner_window_id);
      if (windowId != null && owner === windowId) continue;
      if (typeof isOwnerWindowActive === 'function' && (!owner || !isOwnerWindowActive(owner))) continue;
      const entryId = nonEmptyString(entry.history_id) ?? nonEmptyString(entry.uuid);
      if (entryId) openTabUuids.add(entryId);
      const uuid = nonEmptyString(entry.uuid);
      if (uuid) openTabUuids.add(uuid);
    }
  }
  const usedNumericIds = new Set(
    openTabs.map(tab => tab?.id).filter(id => Number.isInteger(id) && id >= 0 && id < MAX_TAB_ID),
  );
  const minNextTabId = Number.isInteger(nextTabId) && nextTabId >= 0 ? nextTabId : 0;
  const nextNumericCandidate = {
    value: Math.max(minNextTabId, ...Array.from(usedNumericIds, id => id + 1), 0),
  };

  let nextArchive = existingArchive;
  let archiveChanged = false;
  let addedArchive = 0;
  let skippedArchive = 0;
  const importedTagLists = [];

  if (parsed.archive !== undefined) {
    const seen = new Set();
    if (mode === 'replace') {
      nextArchive = [];
      archiveChanged = true;
    } else {
      nextArchive = existingArchive.map(entry => {
        const id = nonEmptyString(entry.id) ?? nonEmptyString(entry.uuid) ?? crypto.randomUUID();
        seen.add(id);
        return { ...entry, id };
      });
    }
    for (const item of parsed.archive) {
      if (seen.has(item.id)) {
        skippedArchive += 1;
        continue;
      }
      seen.add(item.id);
      const { revision: _revision, ...cleanArchive } = structuredClone(item);
      nextArchive.push({ ...cleanArchive, revision: crypto.randomUUID() });
      addedArchive += 1;
      if (Array.isArray(item.request?.tags)) importedTagLists.push(item.request.tags);
    }
    if (mode === 'add' && addedArchive > 0) archiveChanged = true;
  }

  let nextHistory = existingHistory;
  let historyChanged = false;
  let addedHistory = 0;
  let skippedHistory = 0;
  let prunedHistory = 0;
  let evictedHistory = 0;

  if (parsed.history !== undefined) {
    const seen = new Set(openTabUuids);
    const addedHistoryEntries = [];
    if (mode === 'replace') {
      nextHistory = [];
      historyChanged = true;
    } else {
      nextHistory = existingHistory.map(entry => {
        const uuid = historyEntryId(entry);
        seen.add(uuid);
        if (typeof entry.uuid === 'string' && entry.uuid.trim()) {
          seen.add(entry.uuid.trim());
        }
        if (!isolateOpenTabs && Number.isInteger(entry.id) && entry.id >= 0 && entry.id < MAX_TAB_ID) {
          usedNumericIds.add(entry.id);
          if (entry.id >= nextNumericCandidate.value) nextNumericCandidate.value = entry.id + 1;
        }
        return { ...entry };
      });
    }
    const existingRetainedBefore = mode === 'add' && retention
      ? pruneClosedTabs(nextHistory, retention, now)
      : [];

    for (const item of parsed.history) {
      if (seen.has(item.uuid)) {
        skippedHistory += 1;
        continue;
      }
      seen.add(item.uuid);
      const {
        owner_window_id: _windowId,
        owner_tab_id: _tabId,
        active_in_window: _active,
        close_token: _closeToken,
        close_window_id: _closeWindowId,
        incomplete_close: _incompleteClose,
        incomplete_body: _incompleteBody,
        incomplete_parts: _incompleteParts,
        revision: _revision,
        ...clean
      } = structuredClone(item);
      const numericId = allocateNumericId(usedNumericIds, nextNumericCandidate);
      const committed = {
        ...clean,
        id: numericId,
        uuid: item.uuid,
        history_id: item.uuid,
        revision: crypto.randomUUID(),
      };
      nextHistory.push(committed);
      addedHistoryEntries.push(committed);
      addedHistory += 1;
    }
    if (mode === 'add' && addedHistory > 0) historyChanged = true;

    if (retention) {
      const retained = pruneClosedTabs(nextHistory, retention, now);
      const retainedSet = new Set(retained);
      for (const entry of addedHistoryEntries) {
        if (retainedSet.has(entry)) {
          if (Array.isArray(entry.request?.tags)) importedTagLists.push(entry.request.tags);
        } else {
          prunedHistory += 1;
        }
      }
      if (mode === 'add') {
        for (const entry of existingRetainedBefore) {
          if (!retainedSet.has(entry)) evictedHistory += 1;
        }
      }
      nextHistory = retained;
    } else {
      for (const entry of addedHistoryEntries) {
        if (Array.isArray(entry.request?.tags)) importedTagLists.push(entry.request.tags);
      }
    }
  } else if (parsed.archive !== undefined && mode === 'replace') {
    const liveArchiveIds = new Set(nextArchive.map(entry => entry.id));
    let cleaned = false;
    nextHistory = existingHistory.map(entry => {
      if (entry.archive_id !== undefined && !liveArchiveIds.has(entry.archive_id)) {
        const copy = { ...entry, revision: crypto.randomUUID() };
        delete copy.archive_id;
        cleaned = true;
        return copy;
      }
      return entry;
    });
    if (cleaned) historyChanged = true;
  }

  return {
    nextArchive,
    nextHistory,
    archiveChanged,
    historyChanged,
    importedTags: collectImportedTags(importedTagLists),
    counts: {
      has_history: parsed.history !== undefined,
      has_archive: parsed.archive !== undefined,
      added_history: addedHistory,
      skipped_history: skippedHistory,
      pruned_history: prunedHistory,
      evicted_history: evictedHistory,
      added_archive: addedArchive,
      skipped_archive: skippedArchive,
    },
  };
}

export function computeReplacePreviewCounts({
  parsed,
  existingHistory = [],
  openTabs = [],
  retention,
  isolateOpenTabs = true,
  windowId = null,
  isOwnerWindowActive = null,
  now = Date.now(),
}) {
  const plan = applyImportData({
    parsed,
    mode: 'replace',
    existingHistory,
    openTabs,
    retention,
    isolateOpenTabs,
    windowId,
    isOwnerWindowActive,
    now,
  });
  return {
    replaceHistoryCount: parsed.history !== undefined ? plan.nextHistory.length : null,
    replaceArchiveCount: parsed.archive !== undefined ? plan.nextArchive.length : null,
  };
}

async function serializeExportHistoryEntry(entry) {
  if (entry?.attachment == null) return entry;
  const attachment = await attachmentToDataUrl(entry.attachment);
  return { ...entry, attachment };
}

async function serializeExportArchiveEntry(entry) {
  const req = entry?.request;
  if (req?.body_format !== 'binary' || req.body == null || req.body === '') return entry;
  const body = await attachmentToDataUrl(req.body);
  return { ...entry, request: { ...req, body } };
}

export async function exportEntriesToPayload({
  includeHistory,
  includeArchive,
  storedHistory = [],
  archived = [],
  retention = null,
  pruneHistory = true,
  tagColors = null,
  now = Date.now(),
}) {
  if (!includeHistory && !includeArchive) {
    throw new Error('Select at least one collection to export.');
  }
  const candidateStored = includeHistory
    ? (pruneHistory && retention ? pruneClosedTabs(storedHistory, retention, now) : storedHistory)
    : [];
  const [serializedHistory, serializedArchive] = await Promise.all([
    Promise.all(candidateStored.map(serializeExportHistoryEntry)),
    includeArchive ? Promise.all(archived.map(serializeExportArchiveEntry)) : Promise.resolve([]),
  ]);
  return buildExportPayload({
    includeHistory,
    includeArchive,
    openTabs: [],
    storedHistory: serializedHistory,
    archived: serializedArchive,
    retention,
    pruneHistory: false,
    tagColors,
    now,
  });
}

export function prepareImportForStorage(parsed) {
  const prepared = {};
  if (parsed.history !== undefined) {
    prepared.history = parsed.history.map(entry => {
      if (entry.attachment == null) return entry;
      return { ...entry, attachment: dataUrlToStoredAttachment(entry.attachment) };
    });
  }
  if (parsed.archive !== undefined) {
    prepared.archive = parsed.archive.map(entry => {
      const req = entry.request;
      if (req?.body_format !== 'binary' || req.body == null || req.body === '') return entry;
      return {
        ...entry,
        request: { ...req, body: dataUrlToStoredAttachment(req.body) },
      };
    });
  }
  return prepared;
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
  const needArchive = hasArchive;
  const needMeta = hasHistory;
  const storeNames = [
    ...(needHistory ? [STORE_HISTORY] : []),
    ...(needArchive ? [STORE_ARCHIVE] : []),
    ...(needMeta ? [STORE_META] : []),
  ];
  if (storeNames.length === 0) {
    throw new Error('This export file doesn’t contain history or archived items.');
  }
  return db.runTransaction(storeNames, 'readwrite', async stores => {
    const [existingHistory, rawArchive, metaRecords] = await Promise.all([
      needHistory ? stores.history.getAll() : Promise.resolve([]),
      needArchive ? stores.archive.getAll() : Promise.resolve([]),
      needMeta ? stores.meta.getAll() : Promise.resolve([]),
    ]);
    const existingArchive = needArchive ? sortArchiveEntries(rawArchive) : [];
    const activeWindowIds = needMeta ? extractActiveWindowIdsFromMeta(metaRecords, now) : new Set();
    const { historyFingerprint, archiveFingerprint } = computeCollectionFingerprints({
      existingHistory,
      existingArchive,
    });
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
    if (expectedPreview) {
      if (mode === 'add' && hasHistory && plan.counts.evicted_history !== expectedPreview.addEvictedHistoryCount) {
        return {
          stalePreview: { addEvictedHistoryCount: plan.counts.evicted_history },
          ...plan,
        };
      }
      if (mode === 'replace') {
        const nextReplaceHistory = hasHistory ? plan.nextHistory.length : null;
        const nextReplaceArchive = hasArchive ? plan.nextArchive.length : null;
        const historyFingerprintMismatch = hasHistory
          && expectedPreview.historyFingerprint != null
          && historyFingerprint !== expectedPreview.historyFingerprint;
        const archiveFingerprintMismatch = hasArchive
          && expectedPreview.archiveFingerprint != null
          && archiveFingerprint !== expectedPreview.archiveFingerprint;
        if (
          nextReplaceHistory !== expectedPreview.replaceHistoryCount
          || nextReplaceArchive !== expectedPreview.replaceArchiveCount
          || historyFingerprintMismatch
          || archiveFingerprintMismatch
        ) {
          return {
            stalePreview: {
              replaceHistoryCount: nextReplaceHistory,
              replaceArchiveCount: nextReplaceArchive,
              historyFingerprint,
              archiveFingerprint,
            },
            ...plan,
          };
        }
      }
    }
    let orderedArchive = existingArchive;
    if (plan.archiveChanged) {
      await stores.archive.clear();
      orderedArchive = plan.nextArchive.map((entry, index) => ({
        ...entry,
        order: index + 1,
      }));
      for (const entry of orderedArchive) {
        await stores.archive.put(entry);
      }
    }
    if (plan.historyChanged) {
      await syncHistoryStore(stores.history, existingHistory, plan.nextHistory);
    }
    return {
      stalePreview: null,
      ...plan,
      nextArchive: sortArchiveEntries(orderedArchive),
    };
  });
}

export function computeImportPreview({
  parsed,
  existingHistory = [],
  openTabs = [],
  retention,
  isolateOpenTabs = true,
  windowId = null,
  isOwnerWindowActive = null,
  now = Date.now(),
}) {
  const { replaceHistoryCount, replaceArchiveCount } = computeReplacePreviewCounts({
    parsed,
    existingHistory,
    openTabs,
    retention,
    isolateOpenTabs,
    windowId,
    isOwnerWindowActive,
    now,
  });
  const addEvictedHistoryCount = parsed.history !== undefined
    ? applyImportData({
      parsed: { history: parsed.history },
      mode: 'add',
      existingHistory,
      openTabs,
      retention,
      isolateOpenTabs,
      windowId,
      isOwnerWindowActive,
      now,
    }).counts.evicted_history
    : 0;
  return {
    replaceHistoryCount,
    replaceArchiveCount,
    addEvictedHistoryCount,
  };
}

export function selectSearchSnapshotForExport(snapshot, rowIds = null) {
  if (!snapshot) {
    throw new Error('The matching requests are no longer available to export.');
  }
  const allowed = Array.isArray(rowIds) ? new Set(rowIds) : null;
  const keep = entry => !allowed || entry.rowIds.some(id => allowed.has(id));
  const openEntries = (snapshot.openTabs ?? []).filter(keep);
  const historyEntries = (snapshot.history ?? []).filter(keep);
  const archiveEntries = (snapshot.archive ?? []).filter(keep);
  const failedCloseErrors = snapshot.failedCloseErrors;
  for (const entry of historyEntries) {
    if (failedCloseErrors) {
      for (const id of entry.rowIds) {
        const message = failedCloseErrors instanceof Map
          ? failedCloseErrors.get(id)
          : failedCloseErrors[id];
        if (message) throw new Error(message);
      }
    }
    if (typeof entry.item?.close_token === 'string' && entry.item.close_token.length > 0) {
      throw new Error(INCOMPLETE_HISTORY_ERROR);
    }
    if (entry.item?.incomplete_close === true) {
      throw new Error(RECOVERED_INCOMPLETE_HISTORY_ERROR);
    }
    if (entry.item?.incomplete_body === true) {
      throw new Error(INCOMPLETE_BODY_HISTORY_ERROR);
    }
  }
  if (historyEntries.length === 0 && archiveEntries.length === 0) {
    throw new Error(
      openEntries.length > 0
        ? 'Only saved history and archived requests can be exported.'
        : 'The matching requests are no longer available to export.',
    );
  }
  return {
    history: historyEntries.map(entry => entry.item),
    archive: archiveEntries.map(entry => entry.item),
    tagColors: snapshot.tagColors ?? '',
  };
}

export function selectSearchSnapshotItem(snapshot, { searchId, list, id, openTab = null }) {
  if (!snapshot || snapshot.searchId !== searchId) {
    throw new Error('Search results are no longer available. Run the search again.');
  }
  if (Number.isInteger(openTab)) {
    const match = (snapshot.openTabs ?? []).find(entry =>
      entry.rowIds.includes(`open:${openTab}`) || entry.rowIds.includes(`history:${id}`));
    if (!match) {
      throw new Error('This search result is no longer available. Run the search again.');
    }
    return { source: 'open', item: match.item };
  }
  if (list === 'archive') {
    const match = (snapshot.archive ?? []).find(entry => entry.rowIds.includes(`archive:${id}`));
    if (!match) {
      throw new Error('This search result is no longer available. Run the search again.');
    }
    return { source: 'archive', item: match.item };
  }
  const match = (snapshot.history ?? []).find(entry => entry.rowIds.includes(`history:${id}`));
  if (!match) {
    throw new Error('This search result is no longer available. Run the search again.');
  }
  return { source: 'history', item: match.item };
}

export function findAffectedCloseFailure(entries, failedCloseUpdates = null) {
  for (const entry of entries) {
    if (failedCloseUpdates && failedCloseUpdates.size > 0) {
      const failure = failedCloseUpdates.get(historyEntryId(entry));
      if (failure) {
        if (typeof failure === 'string') return failure;
        if (failure.closeToken == null || entry.close_token === failure.closeToken) {
          return failure.message;
        }
      }
    }
    if (typeof entry.close_token === 'string' && entry.close_token.length > 0) {
      return INCOMPLETE_HISTORY_ERROR;
    }
    if (entry.incomplete_close === true) {
      return RECOVERED_INCOMPLETE_HISTORY_ERROR;
    }
    if (entry.incomplete_body === true) {
      return INCOMPLETE_BODY_HISTORY_ERROR;
    }
  }
  return null;
}

export function prepareClosedHistoryForSearch(closedEntries, failedCloseUpdates = null) {
  return closedEntries.flatMap(entry => {
    const hasCloseToken = typeof entry.close_token === 'string' && entry.close_token.length > 0;
    if (!hasCloseToken) return [entry];
    if (failedCloseUpdates && failedCloseUpdates.size > 0) {
      const failure = failedCloseUpdates.get(historyEntryId(entry));
      if (failure && (failure.closeToken == null || entry.close_token === failure.closeToken)) {
        return [{ ...entry, close_failed: true }];
      }
    }
    return [];
  });
}

export function classifyHistoryReopen(entry, failedCloseUpdates = null) {
  const hasCloseToken = typeof entry?.close_token === 'string' && entry.close_token.length > 0;
  const failure = failedCloseUpdates && failedCloseUpdates.size > 0
    ? failedCloseUpdates.get(historyEntryId(entry))
    : null;
  const isFailedClose = Boolean(
    failure && (failure.closeToken == null || entry?.close_token === failure.closeToken),
  );
  if (hasCloseToken && !isFailedClose) {
    throw new Error('This request is still finishing saving from a recently closed tab and cannot be reopened yet.');
  }
  return {
    isFailedClose,
    hadIncompleteBody: entry?.incomplete_close === true
      || entry?.incomplete_body === true
      || isFailedClose,
  };
}

async function readJsonSnapshot(filled, documents) {
  if (documents?.ensureJsonBodySnapshot) {
    const snapshot = await documents.ensureJsonBodySnapshot(filled.json_body);
    return {
      body: snapshot.body,
      incomplete: snapshot.incomplete === true,
    };
  }
  const hadPendingRead = Boolean(documents?.hasPendingRequestRead?.());
  const incompleteBefore = Boolean(documents?.hasRestoredIncompleteBody?.('json'));
  const body = await (documents?.ensureJsonBody?.(filled.json_body)
    ?? Promise.resolve(filled.json_body ?? ''));
  const incompleteAfter = Boolean(documents?.hasRestoredIncompleteBody?.('json'));
  return {
    body,
    incomplete: hadPendingRead ? incompleteAfter : (incompleteBefore || incompleteAfter),
  };
}

async function resolveTabSnapshotParts(filled, documents) {
  const format = filled?.request?.body_format;
  let jsonBody = filled.json_body ?? '';
  let jsonIncomplete = false;
  let jsonError = null;
  try {
    ({ body: jsonBody, incomplete: jsonIncomplete } = await readJsonSnapshot(filled, documents));
  } catch (error) {
    jsonIncomplete = true;
    jsonError = error;
  }
  let attachment = filled.attachment;
  let binaryIncomplete = false;
  let binaryError = null;
  if (documents?.ensureAttachment) {
    try {
      attachment = await documents.ensureAttachment();
    } catch (error) {
      attachment = undefined;
      binaryIncomplete = true;
      binaryError = error;
    }
  }
  if (documents?.hasPendingRequestRead?.() || documents?.hasRestoredIncompleteBody?.('json')) {
    jsonIncomplete = true;
  }
  if ((documents?.hasBinaryFile?.() && !attachment) || documents?.hasRestoredIncompleteBody?.('binary')) {
    attachment = undefined;
    binaryIncomplete = true;
  }
  const activeRestoredIncomplete = Boolean(documents?.hasRestoredIncompleteBody?.(format));
  let activeIncomplete;
  let activeError;
  if (format === 'json') {
    activeIncomplete = jsonIncomplete || activeRestoredIncomplete;
    activeError = jsonError;
  } else if (format === 'binary') {
    activeIncomplete = binaryIncomplete || activeRestoredIncomplete;
    activeError = binaryError;
  } else if (typeof format === 'string' && format.length > 0) {
    activeIncomplete = activeRestoredIncomplete;
    activeError = null;
  } else {
    activeIncomplete = jsonIncomplete || binaryIncomplete || activeRestoredIncomplete;
    activeError = jsonError ?? binaryError;
  }
  return {
    format,
    jsonBody,
    jsonIncomplete,
    attachment,
    binaryIncomplete,
    activeIncomplete,
    activeError,
  };
}

export async function resolveSearchTabSnapshot(filled, documents) {
  const format = filled?.request?.body_format;
  if (documents?.hasRestoredIncompleteBody?.(format)) {
    return { ...filled, incomplete_body: true };
  }
  const {
    jsonBody,
    jsonIncomplete,
    attachment,
    binaryIncomplete,
    activeIncomplete,
  } = await resolveTabSnapshotParts(filled, documents);
  const { incomplete_body: _incompleteBody, incomplete_parts: _incompleteParts, ...base } = filled;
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

export async function ensurePendingJsonBodySnapshot(
  getPendingRead,
  getBody,
  getIncomplete = () => false,
  getFailedCloseError = () => null,
) {
  while (getPendingRead()) {
    await getPendingRead();
  }
  const closeError = getFailedCloseError();
  if (closeError) throw closeError;
  return {
    body: getBody(),
    incomplete: Boolean(getIncomplete()),
  };
}

export async function resolveArchiveBody(request, text, documents) {
  const format = request?.body_format;
  if (documents?.hasRestoredIncompleteBody?.(format)) {
    throw new Error(INCOMPLETE_BODY_HISTORY_ERROR);
  }
  let body = text;
  if (request.body_format === 'json') {
    if (documents?.hasPendingRequestRead?.()) {
      if (documents.ensureJsonBodySnapshot) {
        const snapshot = await documents.ensureJsonBodySnapshot(text);
        body = snapshot.body;
        if (snapshot.incomplete === true) {
          throw new Error(INCOMPLETE_BODY_HISTORY_ERROR);
        }
      } else {
        body = await documents.ensureJsonBody(text);
      }
    } else {
      body = await documents.readJsonBody();
    }
    if (documents?.hasRestoredIncompleteBody?.(format) || documents?.hasPendingRequestRead?.()) {
      throw new Error(INCOMPLETE_BODY_HISTORY_ERROR);
    }
  } else if (request.body_format === 'binary' && documents?.hasBinaryFile?.()) {
    body = await documents.ensureAttachment();
    if (documents?.hasBinaryFile?.() && !body) {
      throw new Error(INCOMPLETE_BODY_HISTORY_ERROR);
    }
  }
  if (documents?.hasRestoredIncompleteBody?.(format)) {
    throw new Error(INCOMPLETE_BODY_HISTORY_ERROR);
  }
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
  const normalizedRestored = normalizeIncompleteParts(restoredParts);
  const [jsonOutcome, binaryOutcome] = await Promise.allSettled([
    needsJson ? Promise.resolve().then(() => ensureJsonBody(fallbackJsonBody)) : Promise.resolve(undefined),
    needsBinary ? Promise.resolve().then(() => ensureAttachment()) : Promise.resolve(undefined),
  ]);
  const patch = {};
  const errors = [];
  let jsonFailed = false;
  let binaryFailed = false;
  if (needsJson) {
    if (jsonOutcome.status === 'fulfilled') {
      patch.json_body = jsonOutcome.value;
    } else {
      jsonFailed = true;
      errors.push(jsonOutcome.reason);
    }
  }
  if (needsBinary) {
    if (binaryOutcome.status === 'fulfilled' && binaryOutcome.value) {
      patch.attachment = binaryOutcome.value;
    } else {
      binaryFailed = true;
      errors.push(
        binaryOutcome.status === 'rejected'
          ? binaryOutcome.reason
          : new Error('Could not encode request attachment.'),
      );
    }
  }
  const remainingParts = incompletePartsList({
    json: jsonFailed || (!needsJson && normalizedRestored.json),
    binary: binaryFailed || (!needsBinary && normalizedRestored.binary),
  });
  return { patch, remainingParts, jsonFailed, binaryFailed, errors };
}

export async function commitPendingClosePatchWithQuotaFallback({
  patch,
  remainingParts,
  bodyFormat,
  commit,
}) {
  try {
    return await commit(patch, remainingParts);
  } catch (error) {
    if (error?.name !== 'QuotaExceededError') {
      throw error;
    }
    const hasJson = patch?.json_body !== undefined;
    const hasAttachment = Boolean(patch?.attachment);
    const binaryCandidate = hasAttachment
      ? {
          patch: { json_body: '', attachment: patch.attachment },
          remaining: incompletePartsList({
            json: true,
            binary: remainingParts.includes('binary'),
          }),
        }
      : null;
    const jsonCandidate = hasJson
      ? {
          patch: { json_body: patch.json_body, attachment: null },
          remaining: incompletePartsList({
            json: remainingParts.includes('json'),
            binary: true,
          }),
        }
      : null;
    let candidates = [];
    if (hasJson && hasAttachment) {
      candidates = bodyFormat === 'binary'
        ? [binaryCandidate, jsonCandidate]
        : [jsonCandidate, binaryCandidate];
    } else if (!hasJson && hasAttachment && (bodyFormat === 'binary' || remainingParts.includes('json'))) {
      candidates = [binaryCandidate];
    } else if (hasJson && !hasAttachment && (bodyFormat === 'json' || remainingParts.includes('binary'))) {
      candidates = [jsonCandidate];
    } else {
      throw error;
    }
    let lastError = error;
    for (const candidate of candidates) {
      try {
        return await commit(candidate.patch, candidate.remaining);
      } catch (retryError) {
        if (retryError?.name !== 'QuotaExceededError') throw retryError;
        lastError = retryError;
      }
    }
    throw lastError;
  }
}

export function createIncompleteBodyTracker(onChange = () => {}) {
  let jsonIncomplete = false;
  let originalJsonIncomplete = false;
  let binaryIncomplete = false;
  let loadMode = null;
  const effectiveJsonIncomplete = () => jsonIncomplete || (loadMode === 'revert' && originalJsonIncomplete);
  const notifyIfChanged = (prevJson, prevBinary, notify = true) => {
    if (notify && (effectiveJsonIncomplete() !== prevJson || binaryIncomplete !== prevBinary)) {
      onChange();
    }
  };
  return {
    markIncomplete(parts = { json: true }) {
      const normalized = normalizeIncompleteParts(parts);
      if (normalized.json) {
        jsonIncomplete = true;
        originalJsonIncomplete = true;
        loadMode = null;
      }
      if (normalized.binary) {
        binaryIncomplete = true;
      }
    },
    parts: () => ({
      json: effectiveJsonIncomplete(),
      binary: binaryIncomplete,
    }),
    isJsonIncomplete: () => effectiveJsonIncomplete(),
    isBinaryIncomplete: () => binaryIncomplete,
    isOriginalIncomplete: () => originalJsonIncomplete,
    isIncomplete: (bodyFormat = null) => {
      if (bodyFormat === 'json') return effectiveJsonIncomplete();
      if (bodyFormat === 'binary') return binaryIncomplete;
      if (typeof bodyFormat === 'string' && bodyFormat.length > 0) return false;
      return effectiveJsonIncomplete() || binaryIncomplete;
    },
    clearJson(notify = false) {
      const prevJson = effectiveJsonIncomplete();
      const prevBinary = binaryIncomplete;
      loadMode = null;
      jsonIncomplete = false;
      notifyIfChanged(prevJson, prevBinary, notify);
    },
    clear(notify = false) {
      this.clearJson(notify);
    },
    clearBinary(notify = false) {
      const prevJson = effectiveJsonIncomplete();
      const prevBinary = binaryIncomplete;
      binaryIncomplete = false;
      notifyIfChanged(prevJson, prevBinary, notify);
    },
    beginLoad({ clearIncomplete = true, revert = false } = {}) {
      const prevJson = effectiveJsonIncomplete();
      const prevBinary = binaryIncomplete;
      loadMode = revert ? 'revert' : (clearIncomplete ? 'clear' : 'preserve');
      notifyIfChanged(prevJson, prevBinary, true);
    },
    finishLoad(installed) {
      const prevJson = effectiveJsonIncomplete();
      const prevBinary = binaryIncomplete;
      const mode = loadMode;
      loadMode = null;
      if (installed) {
        if (mode === 'clear') {
          originalJsonIncomplete = false;
          jsonIncomplete = false;
        } else if (mode === 'revert') {
          jsonIncomplete = originalJsonIncomplete;
        }
      }
      notifyIfChanged(prevJson, prevBinary, true);
    },
    failLoad() {
      const prevJson = effectiveJsonIncomplete();
      const prevBinary = binaryIncomplete;
      loadMode = null;
      notifyIfChanged(prevJson, prevBinary, true);
    },
  };
}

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
      if (activeApply !== null || id !== requestId) return false;
      current = { ...value, requestId: id };
      return true;
    },
    setFailed(id) {
      if (activeApply !== null || id !== requestId) return false;
      current = null;
      return true;
    },
    cancel() {
      requestId += 1;
      current = null;
      activeApply = null;
    },
    suspendActiveApply() {
      if (activeApply === null) {
        requestId += 1;
        return null;
      }
      if (activeApply.commitStarted) {
        return null;
      }
      requestId += 1;
      const suspended = activeApply;
      activeApply = null;
      return suspended;
    },
    beginApply(mode = 'add') {
      if (activeApply !== null || !current) return null;
      requestId += 1;
      current.requestId = requestId;
      const token = { pending: current, applyRequestId: requestId, mode, commitStarted: false };
      activeApply = token;
      return token;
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
      if (clearPending && current === token.pending) {
        current = null;
      }
      activeApply = null;
    },
  };
}

export function computeCollectionFingerprints({ existingHistory = [], existingArchive = [] } = {}) {
  const historyFingerprint = existingHistory
    .map(entry => `${historyEntryId(entry)}:${typeof entry?.revision === 'string' ? entry.revision : ''}`)
    .sort()
    .join('\n');
  const archiveFingerprint = sortArchiveEntries(existingArchive)
    .map(entry => `${nonEmptyString(entry?.id) ?? nonEmptyString(entry?.uuid) ?? ''}:${typeof entry?.revision === 'string' ? entry.revision : ''}`)
    .sort()
    .join('\n');
  return { historyFingerprint, archiveFingerprint };
}

function normalizeTransferKind(kind) {
  return kind === 'import' || kind === 'export' ? kind : 'transfer';
}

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

  const emitBroadcast = (active, kind = null) => {
    if (typeof postMessage !== 'function') return;
    try {
      postMessage({
        type: 'transfer-state',
        sender: windowId,
        active: Boolean(active),
        kind: active ? normalizeTransferKind(kind) : null,
      });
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
    const held = Array.isArray(snapshot?.held) ? snapshot.held : [];
    const mainHeld = held.some(entry => entry?.name === TRANSFER_LOCK_NAME);
    if (!mainHeld) {
      lastBroadcastKind = null;
      setRemoteBusy(null);
      return null;
    }
    let detectedKind = null;
    if (held.some(entry => entry?.name === TRANSFER_LOCK_IMPORT_NAME)) detectedKind = 'import';
    else if (held.some(entry => entry?.name === TRANSFER_LOCK_EXPORT_NAME)) detectedKind = 'export';
    else detectedKind = lastBroadcastKind ?? 'transfer';
    setRemoteBusy(detectedKind);

    if (!waitingForRelease && typeof locks?.request === 'function') {
      waitingForRelease = true;
      void locks.request(TRANSFER_LOCK_NAME, { mode: 'shared' }, () => {}).catch(() => {}).finally(() => {
        waitingForRelease = false;
        void syncRemoteState();
      });
    }
    return detectedKind;
  };

  const runExclusive = async (kind, work) => {
    const normalized = normalizeTransferKind(kind);
    if (localCount > 0) {
      throw new Error(TRANSFER_BUSY_ERROR);
    }
    if (!hasWebLocks) {
      localCount += 1;
      localKind = normalized;
      try {
        return await work();
      } finally {
        localCount -= 1;
        if (localCount === 0) localKind = null;
      }
    }

    const tagLock = normalized === 'import' ? TRANSFER_LOCK_IMPORT_NAME : TRANSFER_LOCK_EXPORT_NAME;
    return locks.request(TRANSFER_LOCK_NAME, { ifAvailable: true }, async lock => {
      if (!lock) {
        void syncRemoteState();
        throw new Error(TRANSFER_BUSY_ERROR);
      }
      return locks.request(tagLock, { ifAvailable: true }, async tag => {
        if (!tag) {
          void syncRemoteState();
          throw new Error(TRANSFER_BUSY_ERROR);
        }
        localCount += 1;
        localKind = normalized;
        lastBroadcastKind = null;
        setRemoteBusy(null);
        emitBroadcast(true, normalized);
        try {
          return await work();
        } finally {
          localCount -= 1;
          if (localCount === 0) {
            localKind = null;
            emitBroadcast(false, null);
          }
        }
      });
    });
  };

  const handleBroadcastMessage = data => {
    if (!hasWebLocks || disposed || !data || data.type !== 'transfer-state') return;
    if (windowId != null && data.sender === windowId) return;
    if (localCount > 0) return;
    if (data.active) {
      const nextKind = normalizeTransferKind(data.kind);
      lastBroadcastKind = nextKind;
      setRemoteBusy(nextKind);
      void syncRemoteState();
    } else {
      lastBroadcastKind = null;
      void syncRemoteState();
    }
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
