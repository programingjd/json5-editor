import { STORE_HISTORY, STORE_META, STORE_OPEN_TABS } from './request-db.js';

const DAY_MS = 24 * 60 * 60 * 1000;
const MAX_TAB_ID = 0xfffffffe;
export const ACTIVE_WINDOW_TTL_MS = 7 * DAY_MS;
export const ACTIVE_WINDOW_REFRESH_MS = 60 * 60 * 1000;
export const META_DEFAULTS_KEY = 'request-defaults';
export const META_TAGS_KEY = 'request-tags';
const ACTIVE_WINDOW_META_PREFIX = 'active-window:';
const WINDOW_LOCK_PREFIX = 'gpui-http-client.window:';

const activeWindowMetaKey = windowId => `${ACTIVE_WINDOW_META_PREFIX}${windowId}`;
export const windowLockName = windowId => `${WINDOW_LOCK_PREFIX}${windowId}`;

// Window liveness. With Web Locks, each window holds its own lock for its lifetime: the browser
// drops it when the page closes or crashes, while a frozen background tab keeps it. Without Web
// Locks, a heartbeat younger than ACTIVE_WINDOW_TTL_MS counts as alive, so a crashed window looks
// alive until its heartbeat expires.
let windowLocks = null;

export function setWindowLocks(locks) {
  windowLocks = typeof locks?.query === 'function' && typeof locks?.request === 'function' ? locks : null;
}

// Ids of windows holding their lock, or null when liveness falls back to heartbeats. IndexedDB
// transactions cannot await other APIs, so callers read this before opening their transaction.
export async function readLockedWindowIds() {
  if (!windowLocks) return null;
  try {
    const { held } = await windowLocks.query();
    const ids = new Set();
    for (const lock of Array.isArray(held) ? held : []) {
      if (typeof lock?.name === 'string' && lock.name.startsWith(WINDOW_LOCK_PREFIX)) {
        ids.add(lock.name.slice(WINDOW_LOCK_PREFIX.length));
      }
    }
    return ids;
  } catch {
    return null;
  }
}

// Whether another page holds `windowId`'s lock, waiting briefly for a page that is unloading (a
// reload) to release it. Null when Web Locks are unavailable.
export async function isWindowLockHeld(windowId, waitMs = 1000) {
  if (!windowLocks || !isNonEmptyString(windowId)) return null;
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), waitMs);
  try {
    await windowLocks.request(windowLockName(windowId), { signal: controller.signal }, () => {});
    return false;
  } catch (error) {
    return error?.name === 'AbortError' ? true : null;
  } finally {
    clearTimeout(timer);
  }
}
const isNonEmptyString = value => typeof value === 'string' && value.length > 0;
const hasCloseToken = entry => isNonEmptyString(entry?.close_token);

export function isClosedTab(tab) {
  return Number.isFinite(tab.closed_at);
}

export function historyEntryId(entry) {
  return String(entry.history_id ?? entry.uuid ?? entry.id);
}

function entryUuid(entry) {
  if (isNonEmptyString(entry?.uuid)) return entry.uuid;
  if (isNonEmptyString(entry?.history_id)) return entry.history_id;
  return null;
}

function randomUuidNotIn(...taken) {
  let candidate;
  do candidate = crypto.randomUUID();
  while (taken.some(set => set.has(candidate)));
  return candidate;
}

export function normalizeIncompleteParts(parts) {
  return Array.isArray(parts)
    ? { json: parts.includes('json'), binary: parts.includes('binary') }
    : { json: parts?.json === true, binary: parts?.binary === true };
}

export function incompletePartsList(parts) {
  const { json, binary } = normalizeIncompleteParts(parts);
  return [...(json ? ['json'] : []), ...(binary ? ['binary'] : [])];
}

export function inferIncompleteParts(entry, { attachmentFailed = false } = {}) {
  const explicit = normalizeIncompleteParts(entry?.incomplete_parts);
  if (explicit.json || explicit.binary) {
    return { json: explicit.json, binary: explicit.binary || Boolean(attachmentFailed) };
  }
  const flagged = entry?.incomplete_body === true || entry?.incomplete_close === true || hasCloseToken(entry);
  const format = entry?.request?.body_format;
  if (attachmentFailed) return { json: flagged && format === 'json', binary: true };
  return { json: flagged && format === 'json', binary: flagged && format === 'binary' };
}

export function isActiveFormatIncomplete(entry, parts = inferIncompleteParts(entry)) {
  const normalized = normalizeIncompleteParts(parts);
  const format = entry?.request?.body_format;
  if (format === 'json') return normalized.json;
  if (format === 'binary') return normalized.binary;
  if (isNonEmptyString(format)) return false;
  return normalized.json || normalized.binary;
}

// Drops an unfinished close marker, keeping `incomplete_close` only when the active body is missing.
function settleCloseToken(entry) {
  const formatIncomplete = isActiveFormatIncomplete(entry);
  const {
    close_token: _closeToken,
    close_window_id: _closeWindowId,
    incomplete_body: _incompleteBody,
    incomplete_close: _incompleteClose,
    ...rest
  } = entry;
  return formatIncomplete ? { ...rest, incomplete_close: true } : rest;
}

export function pruneClosedTabs(closed, retention, now = Date.now()) {
  const ordered = [...closed].sort((a, b) =>
    b.closed_at - a.closed_at
    || (b.id ?? 0) - (a.id ?? 0)
    || String(b.history_id ?? b.uuid ?? '').localeCompare(String(a.history_id ?? a.uuid ?? '')));
  if (!retention) return ordered;
  const limit = retention[retention.mode];
  if (limit === 0) return [];
  if (retention.mode === 'entries') return ordered.slice(0, limit);
  const cutoff = now - limit * DAY_MS;
  return ordered.filter(tab => tab.closed_at > cutoff);
}

function sameAttachment(a, b) {
  if (a === b) return true;
  if (!a || !b) return false;
  return a.name === b.name
    && (a.type ?? '') === (b.type ?? '')
    && (a.last_modified ?? 0) === (b.last_modified ?? 0)
    && a.data === b.data
    && (a.blob_id ?? null) === (b.blob_id ?? null)
    && (a.blob?.size ?? null) === (b.blob?.size ?? null);
}

// Serializes with sorted object keys: rows built by different writers list the same fields in
// different orders, and that alone must not count as a change (it would bump the revision).
const sortedKeys = (_key, value) => (value && typeof value === 'object' && !Array.isArray(value)
  ? Object.fromEntries(Object.keys(value).sort().map(key => [key, value[key]]))
  : value);

function sameHistoryRecord(a, b) {
  if (a === b) return true;
  if (!a || !b) return false;
  return JSON.stringify(a, sortedKeys) === JSON.stringify(b, sortedKeys) && sameAttachment(a.attachment, b.attachment);
}

export async function syncHistoryStore(store, existingEntries, nextEntries) {
  const existingById = new Map(existingEntries.map(entry => [historyEntryId(entry), entry]));
  const nextById = new Map();
  for (const entry of nextEntries) {
    const id = historyEntryId(entry);
    nextById.set(id, entry.uuid === id && entry.history_id === id ? entry : { ...entry, uuid: id, history_id: id });
  }
  for (const id of existingById.keys()) {
    if (!nextById.has(id)) await store.delete(id);
  }
  for (const [id, entry] of nextById) {
    if (!sameHistoryRecord(existingById.get(id), entry)) await store.put(entry);
  }
  return Array.from(nextById.values());
}

const historyTransaction = (db, executor) => db.runTransaction([STORE_HISTORY], 'readwrite', executor);

// Rewrites matching history rows in one transaction; `update` returns the new row or null to skip.
async function updateHistoryEntries(db, update) {
  return historyTransaction(db, async stores => {
    const entries = await stores.history.getAll();
    const updated = [];
    for (const entry of entries) {
      const next = update(entry);
      if (!next) continue;
      await stores.history.put(next);
      updated.push({ id: historyEntryId(next), fromRevision: entry.revision ?? '', toRevision: next.revision });
    }
    return updated;
  });
}

export async function readMetaValue(db, key) {
  const record = await db.runTransaction([STORE_META], 'readonly', stores => stores.meta.get(key));
  return record?.value ?? '';
}

export async function writeMetaValue(db, key, value) {
  await db.runTransaction([STORE_META], 'readwrite', stores => stores.meta.put({ key, value }));
}

const isFreshHeartbeat = (record, now) => {
  const timestamp = Number(record?.updated_at);
  return Number.isFinite(timestamp) && now - timestamp <= ACTIVE_WINDOW_TTL_MS;
};

// `lockedWindowIds` (from readLockedWindowIds) replaces the heartbeats when Web Locks are available.
export function extractActiveWindowIdsFromMeta(metaRecords, now = Date.now(), lockedWindowIds = null) {
  if (lockedWindowIds) return new Set(lockedWindowIds);
  return new Set(metaRecords
    .filter(record => record?.key?.startsWith?.(ACTIVE_WINDOW_META_PREFIX) && isFreshHeartbeat(record, now))
    .map(record => record.key.slice(ACTIVE_WINDOW_META_PREFIX.length)));
}

async function readActiveIdsInTransaction(stores, now, lockedWindowIds = null) {
  if (lockedWindowIds) return new Set(lockedWindowIds);
  return extractActiveWindowIdsFromMeta(await stores.meta.getAll(), now);
}

export async function isWindowActive(db, windowId, now = Date.now()) {
  if (!isNonEmptyString(windowId)) return false;
  const locked = await readLockedWindowIds();
  if (locked) return locked.has(windowId);
  const record = await db.runTransaction([STORE_META], 'readonly', stores =>
    stores.meta.get(activeWindowMetaKey(windowId)));
  return isFreshHeartbeat(record, now);
}

export async function readActiveWindowIds(db, now = Date.now()) {
  const locked = await readLockedWindowIds();
  if (locked) return locked;
  return db.runTransaction([STORE_META], 'readonly', stores => readActiveIdsInTransaction(stores, now));
}

export async function markWindowActive(db, windowId, now = Date.now()) {
  if (!isNonEmptyString(windowId)) return;
  const ownKey = activeWindowMetaKey(windowId);
  await db.runTransaction([STORE_META], 'readwrite', async stores => {
    for (const record of await stores.meta.getAll()) {
      if (record?.key?.startsWith?.(ACTIVE_WINDOW_META_PREFIX) && record.key !== ownKey && !isFreshHeartbeat(record, now)) {
        await stores.meta.delete(record.key);
      }
    }
    await stores.meta.put({ key: ownKey, updated_at: now });
  });
}

export async function markWindowInactive(db, windowId) {
  if (!isNonEmptyString(windowId)) return;
  await db.runTransaction([STORE_META], 'readwrite', stores => stores.meta.delete(activeWindowMetaKey(windowId)));
}

export async function readOpenTabsSnapshot(db, windowId) {
  if (!isNonEmptyString(windowId)) return null;
  return db.runTransaction([STORE_OPEN_TABS], 'readonly', stores => stores.open_tabs.get(windowId));
}

export async function writeOpenTabsSnapshot(db, windowId, workspace, pendingCloses = [], now = Date.now()) {
  if (!isNonEmptyString(windowId)) return;
  await db.runTransaction([STORE_OPEN_TABS], 'readwrite', stores => stores.open_tabs.put({
    ...workspace,
    tabs: Array.isArray(workspace?.tabs) ? workspace.tabs : [],
    pending_closes: Array.isArray(pendingCloses) ? pendingCloses : [],
    window_id: windowId,
    updated_at: now,
  }));
}

export async function deleteOpenTabsSnapshotIfInactive(db, targetWindowId, now = Date.now()) {
  if (!isNonEmptyString(targetWindowId)) return false;
  const locked = await readLockedWindowIds();
  return db.runTransaction([STORE_OPEN_TABS, STORE_META], 'readwrite', async stores => {
    if ((await readActiveIdsInTransaction(stores, now, locked)).has(targetWindowId)) return false;
    await stores.open_tabs.delete(targetWindowId);
    return true;
  });
}

export async function pruneInactiveOpenTabs(db, keepWindowId = null, now = Date.now()) {
  const locked = await readLockedWindowIds();
  return db.runTransaction([STORE_OPEN_TABS, STORE_META], 'readwrite', async stores => {
    const [snapshots, activeWindowIds] = await Promise.all([
      stores.open_tabs.getAll(),
      readActiveIdsInTransaction(stores, now, locked),
    ]);
    const removed = [];
    for (const snapshot of snapshots) {
      const id = snapshot?.window_id;
      if (!id || id === keepWindowId || activeWindowIds.has(id) || isFreshHeartbeat(snapshot, now)) continue;
      await stores.open_tabs.delete(id);
      removed.push(id);
    }
    return removed;
  });
}

export async function readSharedHistory(db) {
  return db.runTransaction([STORE_HISTORY], 'readonly', stores => stores.history.getAll());
}

export async function pruneSharedHistory(db, retention, now = Date.now()) {
  return historyTransaction(db, async stores => {
    const existing = await stores.history.getAll();
    const retained = pruneClosedTabs(existing, retention, now);
    const retainedIds = new Set(retained.map(historyEntryId));
    for (const entry of existing) {
      const id = historyEntryId(entry);
      if (!retainedIds.has(id)) await stores.history.delete(id);
    }
    return { retained };
  });
}

function isOwnOpenHistoryEntry(entry, windowId, openTabIds, openTabUuids) {
  return (
    (windowId != null && entry.owner_window_id === windowId && entry.active_in_window === true
      && Boolean(openTabIds?.has?.(entry.owner_tab_id)))
    || Boolean(openTabUuids?.has?.(historyEntryId(entry)))
  );
}

export function visibleSharedHistory(entries, windowId, openTabIds, openTabUuids = null) {
  return entries.filter(entry => !isOwnOpenHistoryEntry(entry, windowId, openTabIds, openTabUuids));
}

// Inserts or replaces the row this window's tab currently owns, keeping its history id stable.
async function putWindowTabEntry(db, windowId, tabId, preferredUuid, retention, now, build) {
  return historyTransaction(db, async stores => {
    const existing = await stores.history.getAll();
    const entries = [...existing];
    const index = entries.findIndex(entry =>
      entry.owner_window_id === windowId && entry.owner_tab_id === tabId && entry.active_in_window === true);
    const used = new Set(entries.map(entryUuid).filter(Boolean));
    const entryId = entryUuid(entries[index])
      ?? (preferredUuid && !used.has(preferredUuid) ? preferredUuid : randomUuidNotIn(used));
    const next = { ...build(), history_id: entryId, uuid: entryId, revision: crypto.randomUUID() };
    if (index === -1) entries.push(next);
    else entries[index] = next;
    const retained = pruneClosedTabs(entries, retention, now);
    await syncHistoryStore(stores.history, existing, retained);
    return { entryId, retained, revision: next.revision };
  });
}

export async function upsertSharedRunHistory(db, snapshot, windowId, retention, now = Date.now()) {
  return putWindowTabEntry(db, windowId, snapshot.id, entryUuid(snapshot), retention, now, () => ({
    ...snapshot,
    owner_window_id: windowId,
    owner_tab_id: snapshot.id,
    active_in_window: true,
    closed_at: now,
  }));
}

export async function syncSharedRunHistory(db, activeTabs, windowId, retention, now = Date.now()) {
  return historyTransaction(db, async stores => {
    const existing = await stores.history.getAll();
    const tabsById = new Map(activeTabs.map(tab => [tab.id, tab]));
    let changed = false;
    const entries = existing.map(entry => {
      const tab = entry.owner_window_id === windowId && entry.active_in_window === true
        ? tabsById.get(entry.owner_tab_id)
        : undefined;
      if (!tab) return entry;
      const updated = {
        ...tab,
        history_id: entry.history_id,
        uuid: entry.history_id,
        ...(entry.revision != null && { revision: entry.revision }),
        owner_window_id: entry.owner_window_id,
        owner_tab_id: entry.owner_tab_id,
        active_in_window: true,
        closed_at: entry.closed_at,
      };
      if (sameHistoryRecord(entry, updated)) return entry;
      changed = true;
      return { ...updated, revision: crypto.randomUUID() };
    });
    const retained = pruneClosedTabs(entries, retention, now);
    if (changed) await syncHistoryStore(stores.history, existing, retained);
    return { retained, changed };
  });
}

export async function closeSharedHistoryTab(db, closedSnapshot, windowId, retention, now = Date.now()) {
  const {
    owner_window_id: _windowId,
    owner_tab_id: _tabId,
    active_in_window: _active,
    revision: _revision,
    close_window_id: requestedCloseWindowId,
    incomplete_body: _incompleteBody,
    ...snapshot
  } = closedSnapshot;
  const closeWindowId = [requestedCloseWindowId, windowId].find(isNonEmptyString);
  return putWindowTabEntry(db, windowId, closedSnapshot.id, entryUuid(closedSnapshot), retention, now, () => ({
    ...snapshot,
    ...(hasCloseToken(snapshot) && closeWindowId && { close_window_id: closeWindowId }),
  }));
}

export async function patchSharedHistoryEntryWithRevision(
  db,
  id,
  patch,
  expectedCloseToken = null,
  nextRevision = null,
  remainingIncompleteParts = null,
) {
  const empty = { patched: false, fromRevision: null, toRevision: null };
  const hasPatchFields = Boolean(patch && (patch.json_body !== undefined || patch.attachment !== undefined));
  if (!patch || (!hasPatchFields && expectedCloseToken == null)) return empty;
  const target = String(id);
  return historyTransaction(db, async stores => {
    const entry = await stores.history.get(target);
    if (!entry || entry.active_in_window === true
      || (expectedCloseToken != null && entry.close_token !== expectedCloseToken)) {
      return empty;
    }
    let changed = false;
    let updated = { ...entry };
    if (patch.json_body !== undefined && updated.json_body !== patch.json_body) {
      updated.json_body = patch.json_body;
      changed = true;
    }
    if (patch.attachment === null && updated.attachment !== undefined) {
      delete updated.attachment;
      changed = true;
    } else if (patch.attachment && !updated.attachment) {
      updated.attachment = patch.attachment;
      changed = true;
    }
    if (expectedCloseToken != null && updated.close_token === expectedCloseToken) {
      const existingParts = normalizeIncompleteParts(updated.incomplete_parts);
      const explicitRemaining = normalizeIncompleteParts(remainingIncompleteParts);
      const remaining = incompletePartsList({
        json: explicitRemaining.json || (patch.json_body === undefined && existingParts.json),
        binary: explicitRemaining.binary || (patch.attachment === undefined && existingParts.binary),
      });
      const {
        close_token: _closeToken,
        close_window_id: _closeWindowId,
        incomplete_body: _incompleteBody,
        incomplete_close: _incompleteClose,
        incomplete_parts: _incompleteParts,
        ...rest
      } = updated;
      updated = {
        ...rest,
        ...(remaining.length > 0 && isActiveFormatIncomplete(updated, remaining) && { incomplete_close: true }),
        ...(remaining.length > 0 && { incomplete_parts: remaining }),
      };
      changed = true;
    }
    if (!changed) return empty;
    const fromRevision = typeof entry.revision === 'string' ? entry.revision : '';
    const toRevision = nextRevision ?? crypto.randomUUID();
    await stores.history.put({ ...updated, revision: toRevision });
    return { patched: true, fromRevision, toRevision };
  });
}

export async function markSharedHistoryCloseFailed(db, id, expectedCloseToken) {
  const empty = { marked: false, fromRevision: null, toRevision: null };
  if (!isNonEmptyString(expectedCloseToken)) return empty;
  return historyTransaction(db, async stores => {
    const entry = await stores.history.get(String(id));
    if (!entry || entry.active_in_window === true || entry.close_token !== expectedCloseToken) return empty;
    const toRevision = crypto.randomUUID();
    await stores.history.put({ ...settleCloseToken(entry), revision: toRevision });
    return { marked: true, fromRevision: typeof entry.revision === 'string' ? entry.revision : '', toRevision };
  });
}

export async function removeSharedHistory(db, id, expectedRevision = undefined) {
  const target = String(id);
  return historyTransaction(db, async stores => {
    const entry = await stores.history.get(target);
    if (!entry) return { matched: expectedRevision === undefined };
    if (expectedRevision !== undefined && (entry.revision ?? '') !== expectedRevision) return { matched: false };
    await stores.history.delete(target);
    return { matched: true };
  });
}

// A row another window still shows as an open tab. This window's rows go through
// isOwnOpenHistoryEntry instead, which also checks that the tab is still open.
const isOpenInOtherLiveWindow = (entry, windowId, activeWindowIds) => entry.active_in_window === true
  && isNonEmptyString(entry.owner_window_id)
  && entry.owner_window_id !== windowId
  && activeWindowIds.has(entry.owner_window_id);

// Deletes saved history but keeps the rows of tabs still open in any window: nothing recreates
// those rows until their tab runs again or closes.
export async function clearSharedHistory(
  db,
  windowId = null,
  openTabIds = null,
  openTabUuids = null,
  now = Date.now(),
) {
  const locked = await readLockedWindowIds();
  return db.runTransaction([STORE_HISTORY, STORE_META], 'readwrite', async stores => {
    const [existing, activeWindowIds] = await Promise.all([
      stores.history.getAll(),
      readActiveIdsInTransaction(stores, now, locked),
    ]);
    const retained = [];
    const removedIds = [];
    for (const entry of existing) {
      if (isOwnOpenHistoryEntry(entry, windowId, openTabIds, openTabUuids)
        || isOpenInOtherLiveWindow(entry, windowId, activeWindowIds)) {
        retained.push(entry);
        continue;
      }
      const id = historyEntryId(entry);
      await stores.history.delete(entry.uuid ?? id);
      removedIds.push(id);
    }
    return { retained, removedIds, activeWindowIds };
  });
}

export async function recoverPendingCloseTab(db, pendingSnapshot, previousWindowId, retention, now = Date.now()) {
  const closeToken = hasCloseToken(pendingSnapshot) ? pendingSnapshot.close_token : null;
  const provisionalCommitted = pendingSnapshot?.provisional_committed === true;
  if (closeToken !== null) {
    const targetUuid = entryUuid(pendingSnapshot);
    const [healed] = await updateHistoryEntries(db, entry => (
      entry.close_token === closeToken
      && entry.active_in_window !== true
      && (targetUuid == null || historyEntryId(entry) === targetUuid)
        ? { ...settleCloseToken(entry), revision: crypto.randomUUID() }
        : null
    ));
    if (healed) return { entryId: healed.id, recoveredExisting: true };
  }
  if (provisionalCommitted) return { entryId: null, recoveredExisting: false };
  const {
    close_token: _closeToken,
    close_window_id: _closeWindowId,
    provisional_committed: _committed,
    ...recoverable
  } = pendingSnapshot;
  const nextSnapshot = closeToken !== null && isActiveFormatIncomplete(pendingSnapshot)
    ? { ...recoverable, incomplete_close: true }
    : recoverable;
  const { entryId } = await closeSharedHistoryTab(db, nextSnapshot, previousWindowId, retention, now);
  return { entryId, recoveredExisting: false };
}

export async function clearOrphanedCloseTokens(db, now = Date.now()) {
  const locked = await readLockedWindowIds();
  return db.runTransaction([STORE_HISTORY, STORE_META], 'readwrite', async stores => {
    const [entries, activeWindowIds] = await Promise.all([
      stores.history.getAll(),
      readActiveIdsInTransaction(stores, now, locked),
    ]);
    const healed = [];
    for (const entry of entries) {
      if (!hasCloseToken(entry) || !isNonEmptyString(entry.close_window_id)
        || activeWindowIds.has(entry.close_window_id)) {
        continue;
      }
      const toRevision = crypto.randomUUID();
      await stores.history.put({ ...settleCloseToken(entry), revision: toRevision });
      healed.push({
        id: historyEntryId(entry),
        fromRevision: typeof entry.revision === 'string' ? entry.revision : '',
        toRevision,
      });
    }
    return { healed };
  });
}

export async function releaseWindowHistory(db, windowId) {
  const updated = await updateHistoryEntries(db, entry => (
    entry.owner_window_id === windowId && entry.active_in_window === true
      ? { ...entry, active_in_window: false, revision: crypto.randomUUID() }
      : null
  ));
  return { changed: updated.length > 0 };
}

export async function reclaimWindowHistory(
  db,
  previousWindowId,
  windowId,
  openTabIds,
  allowReclaimActive = false,
  now = Date.now(),
) {
  if (!previousWindowId) return { changed: false };
  const locked = previousWindowId !== windowId ? await readLockedWindowIds() : null;
  return db.runTransaction([STORE_HISTORY, STORE_META], 'readwrite', async stores => {
    if (previousWindowId !== windowId
      && (await readActiveIdsInTransaction(stores, now, locked)).has(previousWindowId)) {
      return { changed: false, skippedActiveWindow: true };
    }
    let changed = false;
    for (const entry of await stores.history.getAll()) {
      if (entry.owner_window_id !== previousWindowId || !(entry.active_in_window === false || allowReclaimActive)) {
        continue;
      }
      const {
        owner_window_id: _windowId,
        owner_tab_id: _tabId,
        active_in_window: _active,
        ...unowned
      } = entry;
      const uuid = entry.history_id ?? entry.uuid;
      await stores.history.put({
        ...(openTabIds.has(entry.owner_tab_id)
          ? { ...entry, owner_window_id: windowId, active_in_window: true }
          : unowned),
        ...(uuid && { uuid }),
        revision: crypto.randomUUID(),
      });
      changed = true;
    }
    return { changed };
  });
}

export async function transferOrRemoveRestoredHistory(db, id, {
  tabId,
  windowId,
  hasBeenRun,
  expectedEntryJson = null,
  expectedRevision = null,
  allowActive = false,
}) {
  const target = String(id);
  return historyTransaction(db, async stores => {
    const entry = await stores.history.get(target);
    const revisionMismatch = expectedRevision != null
      ? entry?.revision !== expectedRevision
      : (expectedEntryJson != null && entry?.revision != null);
    if (
      !entry
      || (entry.active_in_window === true && !allowActive)
      || revisionMismatch
      || (expectedEntryJson != null && JSON.stringify(entry) !== expectedEntryJson)
    ) {
      return { matched: false };
    }
    if (!hasBeenRun) {
      await stores.history.delete(target);
      return { matched: true };
    }
    const hadIncompleteState = entry.incomplete_close === true || entry.incomplete_body === true || hasCloseToken(entry);
    const preservedParts = incompletePartsList(
      inferIncompleteParts(hadIncompleteState ? { ...entry, incomplete_body: true } : entry),
    );
    const formatIncomplete = hadIncompleteState && isActiveFormatIncomplete(entry, preservedParts);
    const {
      close_token: _closeToken,
      close_window_id: _closeWindowId,
      incomplete_close: _incompleteClose,
      incomplete_body: _incompleteBody,
      incomplete_parts: _incompleteParts,
      ...rest
    } = entry;
    const uuid = entry.history_id ?? entry.uuid;
    await stores.history.put({
      ...rest,
      ...(uuid && { uuid }),
      id: tabId,
      owner_window_id: windowId,
      owner_tab_id: tabId,
      active_in_window: true,
      ...(formatIncomplete && { incomplete_body: true }),
      ...(preservedParts.length > 0 && { incomplete_parts: preservedParts }),
      revision: crypto.randomUUID(),
    });
    return { matched: true };
  });
}

export function pickUnusedTabId(session, preferredId) {
  const tabs = session?.tabs ?? [];
  const usedIds = new Set(tabs.map(tab => tab.id));
  if (Number.isInteger(preferredId) && preferredId >= 0 && preferredId < MAX_TAB_ID && !usedIds.has(preferredId)) {
    return preferredId;
  }
  let candidate = Math.max(session?.next_tab_id ?? 0, ...tabs.map(tab => tab.id + 1), 0);
  while (usedIds.has(candidate) && candidate < MAX_TAB_ID) candidate += 1;
  return candidate;
}

export function historyRequestPreview(tab) {
  const { headers, body_format, url_encoded, multipart, text } = tab.request;
  return {
    headers: headers.rows.filter(({ name, enabled = true }) => enabled && name.trim())
      .map(({ name, value }) => `${name}: ${value}`).join('\n'),
    body_format,
    body: { json: tab.json_body, url_encoded, multi_part: multipart, text, binary: tab.attachment }[body_format],
  };
}

// Gives every tab a UUID unique among the tabs and not owned by another history row, keeping `owned` UUIDs.
function assignTabUuids(tabs, sharedUuids, ownedUuid, keepCurrent = true) {
  const seen = new Set();
  return tabs.map(tab => {
    const owned = ownedUuid(tab);
    let candidate = owned ?? (keepCurrent ? entryUuid(tab) : null);
    if (!candidate || seen.has(candidate) || (candidate !== owned && sharedUuids.has(candidate))) {
      candidate = randomUuidNotIn(sharedUuids, seen);
    }
    seen.add(candidate);
    return candidate;
  });
}

export function reconcileRestoredTabUuids(tabs, sharedEntries = [], previousWindowId = null, previousWindowActive = undefined) {
  const duplicatedLiveWindow = previousWindowActive === true
    || (previousWindowActive === undefined && Boolean(previousWindowId) && sharedEntries.some(entry =>
      entry.owner_window_id === previousWindowId && entry.active_in_window === true));
  const previousRunUuids = new Map(duplicatedLiveWindow || !previousWindowId ? [] : sharedEntries
    .filter(entry => entry.owner_window_id === previousWindowId
      && (entry.active_in_window === false || previousWindowActive === false))
    .map(entry => [entry.owner_tab_id, entryUuid(entry)])
    .filter(([, uuid]) => Boolean(uuid)));
  const sharedUuids = new Set(sharedEntries.map(entryUuid).filter(Boolean));
  const uuids = assignTabUuids(
    tabs,
    sharedUuids,
    tab => (duplicatedLiveWindow ? null : previousRunUuids.get(tab.id) ?? null),
    !duplicatedLiveWindow,
  );
  tabs.forEach((tab, index) => { tab.uuid = uuids[index]; });
  return tabs;
}

export function tabRestoredIncompleteParts(
  tab,
  sharedEntries = [],
  previousWindowId = null,
  previousWindowActive = false,
  restoredAttachment = false,
) {
  const parts = inferIncompleteParts(tab, { attachmentFailed: Boolean(tab?.attachment && !restoredAttachment) });
  const matched = !previousWindowActive && previousWindowId && Array.isArray(sharedEntries)
    ? sharedEntries.find(entry =>
      entry.owner_window_id === previousWindowId
      && entry.owner_tab_id === tab?.id
      && (entry.incomplete_body === true || entry.incomplete_parts?.length > 0))
    : undefined;
  if (!matched) return parts;
  const inherited = inferIncompleteParts(matched);
  return { json: parts.json || inherited.json, binary: parts.binary || inherited.binary };
}

export function reconcileLiveTabUuids(openTabs, sharedEntries = [], windowId = null) {
  const ownedBySelfTab = new Map(sharedEntries
    .filter(entry => entry.active_in_window === true && windowId && entry.owner_window_id === windowId
      && Number.isInteger(entry.owner_tab_id) && entryUuid(entry))
    .map(entry => [entry.owner_tab_id, entryUuid(entry)]));
  const sharedUuids = new Set(sharedEntries.map(entryUuid).filter(Boolean));
  const uuids = assignTabUuids(openTabs, sharedUuids, tab => ownedBySelfTab.get(tab.id) ?? null);
  const changes = [];
  openTabs.forEach((tab, index) => {
    if (tab.uuid === uuids[index]) return;
    tab.uuid = uuids[index];
    changes.push({ id: tab.id, uuid: uuids[index] });
  });
  return changes;
}
