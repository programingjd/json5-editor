import { STORE_HISTORY, STORE_META, STORE_OPEN_TABS } from './request-db.js';

const DAY_MS = 24 * 60 * 60 * 1000;
export const ACTIVE_WINDOW_TTL_MS = 7 * DAY_MS;
export const ACTIVE_WINDOW_REFRESH_MS = 60 * 60 * 1000;
export const META_DEFAULTS_KEY = 'request-defaults';
export const META_TAGS_KEY = 'request-tags';
export const ACTIVE_WINDOW_META_PREFIX = 'active-window:';

export function activeWindowMetaKey(windowId) {
  return `${ACTIVE_WINDOW_META_PREFIX}${windowId}`;
}

export function isClosedTab(tab) {
  return Number.isFinite(tab.closed_at);
}

export function historyEntryId(entry) {
  return String(entry.history_id ?? entry.uuid ?? entry.id);
}

function entryUuid(entry) {
  if (typeof entry?.uuid === 'string' && entry.uuid.length > 0) return entry.uuid;
  if (typeof entry?.history_id === 'string' && entry.history_id.length > 0) return entry.history_id;
  return null;
}

export function normalizeIncompleteParts(parts) {
  if (Array.isArray(parts)) {
    return {
      json: parts.includes('json'),
      binary: parts.includes('binary'),
    };
  }
  return {
    json: parts?.json === true,
    binary: parts?.binary === true,
  };
}

export function incompletePartsList(parts) {
  const normalized = normalizeIncompleteParts(parts);
  const list = [];
  if (normalized.json) list.push('json');
  if (normalized.binary) list.push('binary');
  return list;
}

function mergeIncompleteParts(...items) {
  return items.reduce((acc, item) => {
    const next = normalizeIncompleteParts(item);
    return {
      json: acc.json || next.json,
      binary: acc.binary || next.binary,
    };
  }, { json: false, binary: false });
}

export function inferIncompleteParts(entry, { attachmentFailed = false } = {}) {
  const hasExplicitParts = Array.isArray(entry?.incomplete_parts)
    && entry.incomplete_parts.some(part => part === 'json' || part === 'binary');
  if (hasExplicitParts) {
    const explicit = normalizeIncompleteParts(entry.incomplete_parts);
    return {
      json: explicit.json,
      binary: explicit.binary || Boolean(attachmentFailed),
    };
  }
  const hasIncompleteFlag = entry?.incomplete_body === true
    || entry?.incomplete_close === true
    || (typeof entry?.close_token === 'string' && entry.close_token.length > 0);
  if (attachmentFailed) {
    const format = entry?.request?.body_format;
    return {
      json: hasIncompleteFlag && format === 'json',
      binary: true,
    };
  }
  if (!hasIncompleteFlag) {
    return { json: false, binary: false };
  }
  const format = entry?.request?.body_format;
  if (format === 'json') return { json: true, binary: false };
  if (format === 'binary') return { json: false, binary: true };
  return { json: false, binary: false };
}

export function isActiveFormatIncomplete(entry, parts = inferIncompleteParts(entry)) {
  const normalized = normalizeIncompleteParts(parts);
  const format = entry?.request?.body_format;
  if (format === 'json') return normalized.json;
  if (format === 'binary') return normalized.binary;
  if (typeof format === 'string' && format.length > 0) return false;
  return normalized.json || normalized.binary;
}

function allocateUniqueUuid(entries, preferredUuid = null) {
  const used = new Set(entries.map(entryUuid).filter(Boolean));
  let candidate = preferredUuid && !used.has(preferredUuid) ? preferredUuid : crypto.randomUUID();
  while (used.has(candidate)) {
    candidate = crypto.randomUUID();
  }
  return candidate;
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

function stripInactiveBodyForQuota(entry) {
  const format = entry?.request?.body_format;
  const hasFormat = typeof format === 'string' && format.length > 0;
  const hasCloseToken = typeof entry?.close_token === 'string' && entry.close_token.length > 0;
  const parts = normalizeIncompleteParts(entry?.incomplete_parts);
  let next = entry;
  let stripped = false;
  if (
    typeof next?.json_body === 'string'
    && next.json_body.length > 0
    && ((hasFormat && format !== 'json') || (hasCloseToken && parts.json))
  ) {
    next = { ...next, json_body: '' };
    parts.json = true;
    stripped = true;
  }
  if (
    next?.attachment !== undefined
    && ((hasFormat && format !== 'binary') || (hasCloseToken && parts.binary))
  ) {
    const { attachment: _attachment, ...withoutAttachment } = next === entry ? { ...next } : next;
    next = withoutAttachment;
    parts.binary = true;
    stripped = true;
  }
  if (!stripped) return null;
  const nextParts = incompletePartsList(parts);
  return {
    ...next,
    ...(nextParts.length > 0 && { incomplete_parts: nextParts }),
  };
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

function sameHistoryRecord(a, b) {
  if (a === b) return true;
  if (!a || !b) return false;
  return JSON.stringify(a) === JSON.stringify(b) && sameAttachment(a.attachment, b.attachment);
}

export async function syncHistoryStore(store, existingEntries, nextEntries) {
  const existingById = new Map(existingEntries.map(entry => [historyEntryId(entry), entry]));
  const nextById = new Map();
  for (const entry of nextEntries) {
    const id = historyEntryId(entry);
    const normalized = entry.uuid === id && entry.history_id === id
      ? entry
      : { ...entry, uuid: id, history_id: id };
    nextById.set(id, normalized);
  }
  for (const [id] of existingById) {
    if (!nextById.has(id)) {
      await store.delete(id);
    }
  }
  for (const [id, entry] of nextById) {
    const prev = existingById.get(id);
    if (!prev || !sameHistoryRecord(prev, entry)) {
      await store.put(entry);
    }
  }
  return Array.from(nextById.values());
}

async function runHistoryTargetWrite(
  db,
  retention,
  { stripOnFallback = false, allowEvictOnQuota = false, now = Date.now(), mutator },
) {
  let maxOthers = Infinity;
  let stripTarget = false;

  for (;;) {
    let failedOthersCount = null;
    let canStripTarget = false;
    try {
      return await db.runTransaction([STORE_HISTORY], 'readwrite', async stores => {
        const existing = await stores.history.getAll();
        const mutation = mutator(existing);
        if (mutation.earlyReturn !== undefined) {
          return mutation.earlyReturn;
        }
        const effectiveRetention = retention ?? { mode: 'entries', entries: mutation.entries.length };
        const retained = pruneClosedTabs(mutation.entries, effectiveRetention, now);
        const targetId = mutation.targetId;
        const targetEntry = targetId != null
          ? retained.find(item => historyEntryId(item) === targetId)
          : undefined;
        if (!targetEntry) {
          failedOthersCount = 0;
          await syncHistoryStore(stores.history, existing, retained);
          return {
            ...(mutation.result ?? {}),
            retained,
            droppedForSpace: 0,
            revision: mutation.targetRevision ?? null,
          };
        }
        const activeOthers = retained.filter(item => item !== targetEntry && item.active_in_window === true);
        const closedOthers = retained.filter(item => item !== targetEntry && item.active_in_window !== true);
        const keptClosedCount = maxOthers === Infinity
          ? closedOthers.length
          : Math.min(maxOthers, closedOthers.length);
        failedOthersCount = allowEvictOnQuota ? keptClosedCount : 0;

        let effectiveTarget = targetEntry;
        if (stripTarget) {
          effectiveTarget = stripInactiveBodyForQuota(targetEntry) ?? targetEntry;
        } else {
          canStripTarget = stripInactiveBodyForQuota(targetEntry) !== null;
        }

        let candidate;
        if (keptClosedCount === closedOthers.length && effectiveTarget === targetEntry) {
          candidate = retained;
        } else {
          const keepSet = new Set([
            ...activeOthers,
            ...closedOthers.slice(0, keptClosedCount),
          ]);
          candidate = [];
          for (const item of retained) {
            if (item === targetEntry) candidate.push(effectiveTarget);
            else if (keepSet.has(item)) candidate.push(item);
          }
        }
        await syncHistoryStore(stores.history, existing, candidate);
        return {
          ...(mutation.result ?? {}),
          retained: candidate,
          droppedForSpace: retained.length - candidate.length,
          revision: effectiveTarget.revision ?? null,
        };
      });
    } catch (error) {
      if (error?.name !== 'QuotaExceededError') throw error;
      if (failedOthersCount != null && failedOthersCount > 0) {
        maxOthers = Math.floor(failedOthersCount / 2);
        continue;
      }
      if (stripOnFallback && !stripTarget && canStripTarget) {
        stripTarget = true;
        maxOthers = Infinity;
        continue;
      }
      throw error;
    }
  }
}

export async function readMetaValue(db, key) {
  const record = await db.runTransaction([STORE_META], 'readonly', stores => stores.meta.get(key));
  return record?.value ?? '';
}

export async function writeMetaValue(db, key, value) {
  await db.runTransaction([STORE_META], 'readwrite', stores => stores.meta.put({ key, value }));
}

export function extractActiveWindowIdsFromMeta(metaRecords, now = Date.now()) {
  const activeIds = new Set();
  for (const record of metaRecords) {
    if (typeof record?.key !== 'string' || !record.key.startsWith(ACTIVE_WINDOW_META_PREFIX)) continue;
    const timestamp = Number(record.updated_at);
    if (Number.isFinite(timestamp) && now - timestamp <= ACTIVE_WINDOW_TTL_MS) {
      activeIds.add(record.key.slice(ACTIVE_WINDOW_META_PREFIX.length));
    }
  }
  return activeIds;
}

export async function isWindowActive(db, windowId, now = Date.now()) {
  if (typeof windowId !== 'string' || windowId.length === 0) return false;
  const record = await db.runTransaction([STORE_META], 'readonly', stores =>
    stores.meta.get(activeWindowMetaKey(windowId)));
  const timestamp = Number(record?.updated_at);
  return Number.isFinite(timestamp) && now - timestamp <= ACTIVE_WINDOW_TTL_MS;
}

export async function readActiveWindowIds(db, now = Date.now()) {
  const metaRecords = await db.runTransaction([STORE_META], 'readonly', stores => stores.meta.getAll());
  return extractActiveWindowIdsFromMeta(metaRecords, now);
}

export async function markWindowActive(db, windowId, now = Date.now()) {
  if (typeof windowId !== 'string' || windowId.length === 0) return;
  await db.runTransaction([STORE_META], 'readwrite', async stores => {
    const records = await stores.meta.getAll();
    for (const record of records) {
      if (typeof record?.key !== 'string' || !record.key.startsWith(ACTIVE_WINDOW_META_PREFIX)) continue;
      if (record.key === activeWindowMetaKey(windowId)) continue;
      const timestamp = Number(record.updated_at);
      if (!Number.isFinite(timestamp) || now - timestamp > ACTIVE_WINDOW_TTL_MS) {
        await stores.meta.delete(record.key);
      }
    }
    await stores.meta.put({ key: activeWindowMetaKey(windowId), updated_at: now });
  });
}

export async function markWindowInactive(db, windowId) {
  if (typeof windowId !== 'string' || windowId.length === 0) return;
  await db.runTransaction([STORE_META], 'readwrite', stores =>
    stores.meta.delete(activeWindowMetaKey(windowId)));
}

export async function readOpenTabsSnapshot(db, windowId) {
  if (typeof windowId !== 'string' || windowId.length === 0) return null;
  return db.runTransaction([STORE_OPEN_TABS], 'readonly', stores => stores.open_tabs.get(windowId));
}

export async function readAllOpenTabSnapshots(db) {
  return db.runTransaction([STORE_OPEN_TABS], 'readonly', stores => stores.open_tabs.getAll());
}

export async function writeOpenTabsSnapshot(db, windowId, workspace, pendingCloses = [], now = Date.now()) {
  if (typeof windowId !== 'string' || windowId.length === 0) {
    return { omittedAttachments: false };
  }
  const active = Array.isArray(workspace?.tabs) ? workspace.tabs : [];
  try {
    await db.runTransaction([STORE_OPEN_TABS], 'readwrite', stores =>
      stores.open_tabs.put({
        ...workspace,
        tabs: active,
        pending_closes: Array.isArray(pendingCloses) ? pendingCloses : [],
        window_id: windowId,
        updated_at: now,
      }));
    return { omittedAttachments: false };
  } catch (error) {
    if (error?.name !== 'QuotaExceededError' || !active.some(tab => tab.attachment)) {
      throw error;
    }
    const strippedTabs = active.map(({ attachment, ...tab }) => (
      attachment
        ? {
          ...tab,
          incomplete_body: true,
          incomplete_parts: incompletePartsList(mergeIncompleteParts(tab.incomplete_parts, { binary: true })),
        }
        : tab
    ));
    await db.runTransaction([STORE_OPEN_TABS], 'readwrite', stores =>
      stores.open_tabs.put({
        ...workspace,
        tabs: strippedTabs,
        pending_closes: Array.isArray(pendingCloses) ? pendingCloses : [],
        window_id: windowId,
        updated_at: now,
      }));
    return { omittedAttachments: true };
  }
}

export async function deleteOpenTabsSnapshot(db, windowId) {
  if (typeof windowId !== 'string' || windowId.length === 0) return;
  await db.runTransaction([STORE_OPEN_TABS], 'readwrite', stores => stores.open_tabs.delete(windowId));
}

export async function deleteOpenTabsSnapshotIfInactive(db, targetWindowId, now = Date.now()) {
  if (typeof targetWindowId !== 'string' || targetWindowId.length === 0) return false;
  return db.runTransaction([STORE_OPEN_TABS, STORE_META], 'readwrite', async stores => {
    const metaRecords = await stores.meta.getAll();
    const activeWindowIds = extractActiveWindowIdsFromMeta(metaRecords, now);
    if (activeWindowIds.has(targetWindowId)) return false;
    await stores.open_tabs.delete(targetWindowId);
    return true;
  });
}

export async function pruneInactiveOpenTabs(db, keepWindowId = null, now = Date.now()) {
  return db.runTransaction([STORE_OPEN_TABS, STORE_META], 'readwrite', async stores => {
    const [snapshots, metaRecords] = await Promise.all([
      stores.open_tabs.getAll(),
      stores.meta.getAll(),
    ]);
    const activeWindowIds = extractActiveWindowIdsFromMeta(metaRecords, now);
    const removed = [];
    for (const snapshot of snapshots) {
      const id = snapshot?.window_id;
      if (!id || id === keepWindowId || activeWindowIds.has(id)) continue;
      const updatedAt = Number(snapshot.updated_at);
      if (!Number.isFinite(updatedAt) || now - updatedAt > ACTIVE_WINDOW_TTL_MS) {
        await stores.open_tabs.delete(id);
        removed.push(id);
      }
    }
    return removed;
  });
}

export async function readSharedHistory(db) {
  return db.runTransaction([STORE_HISTORY], 'readonly', stores => stores.history.getAll());
}

export async function writeSharedHistory(db, entries, retention, now = Date.now()) {
  const pruned = pruneClosedTabs(entries, retention, now);
  const requestedSize = pruned.length;
  let limit = pruned.length;
  for (;;) {
    const candidate = limit === pruned.length ? pruned : pruned.slice(0, limit);
    try {
      await db.runTransaction([STORE_HISTORY], 'readwrite', async stores => {
        const existing = await stores.history.getAll();
        await syncHistoryStore(stores.history, existing, candidate);
      });
      return { retained: candidate, droppedForSpace: requestedSize - candidate.length };
    } catch (error) {
      if (error?.name !== 'QuotaExceededError' || limit === 0) throw error;
      limit = Math.floor(limit / 2);
    }
  }
}

export async function pruneSharedHistory(db, retention, now = Date.now()) {
  return db.runTransaction([STORE_HISTORY], 'readwrite', async stores => {
    const existing = await stores.history.getAll();
    const retained = pruneClosedTabs(existing, retention, now);
    const retainedIds = new Set(retained.map(historyEntryId));
    for (const entry of existing) {
      const id = historyEntryId(entry);
      if (!retainedIds.has(id)) {
        await stores.history.delete(id);
      }
    }
    return { retained, droppedForSpace: 0 };
  });
}

export async function writeSharedHistoryStrict(db, entries, retention, now = Date.now()) {
  const retained = pruneClosedTabs(entries, retention, now);
  await db.runTransaction([STORE_HISTORY], 'readwrite', async stores => {
    const existing = await stores.history.getAll();
    await syncHistoryStore(stores.history, existing, retained);
  });
  return { retained, droppedForSpace: 0 };
}

export function visibleSharedHistory(entries, windowId, openTabIds, openTabUuids = null) {
  return entries.filter(entry => !(
    (entry.owner_window_id === windowId
      && entry.active_in_window === true
      && openTabIds.has(entry.owner_tab_id))
    || (openTabUuids != null && openTabUuids.has(historyEntryId(entry)))
  ));
}

export async function upsertSharedRunHistory(db, snapshot, windowId, retention, now = Date.now()) {
  return runHistoryTargetWrite(db, retention, {
    stripOnFallback: false,
    allowEvictOnQuota: false,
    now,
    mutator(existingEntries) {
      const entries = [...existingEntries];
      const index = entries.findIndex(entry =>
        entry.owner_window_id === windowId
        && entry.owner_tab_id === snapshot.id
        && entry.active_in_window === true);
      const existing = index !== -1 ? entries[index] : undefined;
      const history_id = entryUuid(existing) ?? allocateUniqueUuid(entries, entryUuid(snapshot));
      const next = {
        ...snapshot,
        history_id,
        uuid: history_id,
        revision: crypto.randomUUID(),
        owner_window_id: windowId,
        owner_tab_id: snapshot.id,
        active_in_window: true,
        closed_at: now,
      };
      if (index !== -1) entries[index] = next;
      else entries.push(next);
      return {
        entries,
        targetId: history_id,
        targetRevision: next.revision,
        result: { entryId: history_id },
      };
    },
  });
}

export async function syncSharedRunHistory(db, activeTabs, windowId, retention, now = Date.now()) {
  return db.runTransaction([STORE_HISTORY], 'readwrite', async stores => {
    const existing = await stores.history.getAll();
    const tabsById = new Map(activeTabs.map(tab => [tab.id, tab]));
    const updatedEntries = [...existing];
    let changed = false;
    for (let index = 0; index < updatedEntries.length; index += 1) {
      const entry = updatedEntries[index];
      if (entry.owner_window_id !== windowId || entry.active_in_window !== true) continue;
      const tab = tabsById.get(entry.owner_tab_id);
      if (!tab) continue;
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
      if (!sameHistoryRecord(entry, updated)) {
        updated.revision = crypto.randomUUID();
        updatedEntries[index] = updated;
        changed = true;
      }
    }
    if (!changed) {
      return { retained: pruneClosedTabs(existing, retention, now), droppedForSpace: 0 };
    }
    const retained = pruneClosedTabs(updatedEntries, retention, now);
    await syncHistoryStore(stores.history, existing, retained);
    return { retained, droppedForSpace: 0 };
  });
}

export async function closeSharedHistoryTab(db, closedSnapshot, windowId, retention, now = Date.now()) {
  const {
    owner_window_id: _windowId,
    owner_tab_id: _tabId,
    active_in_window: _active,
    revision: _revision,
    close_window_id: _closeWindowId,
    incomplete_body: _incompleteBody,
    ...snapshot
  } = closedSnapshot;
  const hasCloseToken = typeof snapshot.close_token === 'string' && snapshot.close_token.length > 0;
  const closeWindowId = typeof _closeWindowId === 'string' && _closeWindowId.length > 0
    ? _closeWindowId
    : (typeof windowId === 'string' && windowId.length > 0 ? windowId : null);

  return runHistoryTargetWrite(db, retention, {
    stripOnFallback: true,
    allowEvictOnQuota: true,
    now,
    mutator(existingEntries) {
      const entries = [...existingEntries];
      const index = entries.findIndex(entry =>
        entry.owner_window_id === windowId
        && entry.owner_tab_id === closedSnapshot.id
        && entry.active_in_window === true);
      const existing = index !== -1 ? entries[index] : undefined;
      const history_id = entryUuid(existing) ?? allocateUniqueUuid(entries, entryUuid(closedSnapshot));
      const closed = {
        ...snapshot,
        history_id,
        uuid: history_id,
        revision: crypto.randomUUID(),
        ...(hasCloseToken && closeWindowId !== null && { close_window_id: closeWindowId }),
      };
      if (index !== -1) entries[index] = closed;
      else entries.push(closed);
      return {
        entries,
        targetId: history_id,
        targetRevision: closed.revision,
        result: { entryId: history_id },
      };
    },
  });
}

export async function patchSharedHistoryEntryWithRevision(
  db,
  id,
  patch,
  expectedCloseToken = null,
  nextRevision = null,
  remainingIncompleteParts = null,
  retention = null,
  { allowEvictOnQuota = false, now = Date.now() } = {},
) {
  const empty = { patched: false, fromRevision: null, toRevision: null };
  const hasPatchFields = Boolean(patch && (patch.json_body !== undefined || patch.attachment !== undefined));
  if (!patch || (!hasPatchFields && expectedCloseToken == null)) return empty;
  const target = String(id);
  const toRevision = nextRevision ?? crypto.randomUUID();

  const applyToEntry = entry => {
    let changed = false;
    const updated = { ...entry };
    if (patch.json_body !== undefined && updated.json_body !== patch.json_body) {
      updated.json_body = patch.json_body;
      changed = true;
    }
    if (patch.attachment === null) {
      if (updated.attachment !== undefined) {
        delete updated.attachment;
        changed = true;
      }
    } else if (patch.attachment && !updated.attachment) {
      updated.attachment = patch.attachment;
      changed = true;
    }
    if (expectedCloseToken != null && updated.close_token === expectedCloseToken) {
      delete updated.close_token;
      delete updated.close_window_id;
      delete updated.incomplete_body;
      const existingParts = normalizeIncompleteParts(updated.incomplete_parts);
      const explicitRemaining = normalizeIncompleteParts(remainingIncompleteParts);
      const remaining = incompletePartsList({
        json: explicitRemaining.json || (patch.json_body === undefined && existingParts.json),
        binary: explicitRemaining.binary || (patch.attachment === undefined && existingParts.binary),
      });
      const formatStillIncomplete = remaining.length > 0 && isActiveFormatIncomplete(updated, remaining);
      if (formatStillIncomplete) {
        updated.incomplete_close = true;
      } else {
        delete updated.incomplete_close;
      }
      if (remaining.length > 0) {
        updated.incomplete_parts = remaining;
      } else {
        delete updated.incomplete_parts;
      }
      changed = true;
    }
    if (!changed) return null;
    const fromRevision = typeof updated.revision === 'string' ? updated.revision : '';
    updated.revision = toRevision;
    return { updated, fromRevision, toRevision };
  };

  if (allowEvictOnQuota) {
    return runHistoryTargetWrite(db, retention, {
      stripOnFallback: false,
      allowEvictOnQuota: true,
      now,
      mutator(existingEntries) {
        const index = existingEntries.findIndex(item =>
          historyEntryId(item) === target
          && item.active_in_window !== true
          && (expectedCloseToken == null || item.close_token === expectedCloseToken));
        if (index === -1) return { earlyReturn: empty };
        const applied = applyToEntry(existingEntries[index]);
        if (!applied) return { earlyReturn: empty };
        const entries = [...existingEntries];
        entries[index] = applied.updated;
        return {
          entries,
          targetId: target,
          targetRevision: applied.toRevision,
          result: { patched: true, fromRevision: applied.fromRevision, toRevision: applied.toRevision },
        };
      },
    });
  }

  return db.runTransaction([STORE_HISTORY], 'readwrite', async stores => {
    const entry = await stores.history.get(target);
    if (
      !entry
      || entry.active_in_window === true
      || (expectedCloseToken != null && entry.close_token !== expectedCloseToken)
    ) {
      return empty;
    }
    const applied = applyToEntry(entry);
    if (!applied) return empty;
    await stores.history.put(applied.updated);
    return { patched: true, fromRevision: applied.fromRevision, toRevision: applied.toRevision };
  });
}

export async function markSharedHistoryCloseFailed(db, id, expectedCloseToken) {
  const empty = { marked: false, fromRevision: null, toRevision: null };
  if (typeof expectedCloseToken !== 'string' || expectedCloseToken.length === 0) return empty;
  const target = String(id);
  const toRevision = crypto.randomUUID();
  return db.runTransaction([STORE_HISTORY], 'readwrite', async stores => {
    const entry = await stores.history.get(target);
    if (!entry || entry.active_in_window === true || entry.close_token !== expectedCloseToken) {
      return empty;
    }
    const fromRevision = typeof entry.revision === 'string' ? entry.revision : '';
    const updated = { ...entry };
    const formatIncomplete = isActiveFormatIncomplete(updated);
    delete updated.close_token;
    delete updated.close_window_id;
    delete updated.incomplete_body;
    if (formatIncomplete) {
      updated.incomplete_close = true;
    } else {
      delete updated.incomplete_close;
    }
    updated.revision = toRevision;
    await stores.history.put(updated);
    return { marked: true, fromRevision, toRevision };
  });
}

export async function removeSharedHistory(db, id, retention, expectedRevision = undefined, now = Date.now()) {
  const target = String(id);
  return db.runTransaction([STORE_HISTORY], 'readwrite', async stores => {
    const entries = await stores.history.getAll();
    const index = entries.findIndex(entry => historyEntryId(entry) === target);
    if (index === -1) {
      return {
        retained: pruneClosedTabs(entries, retention, now),
        droppedForSpace: 0,
        matched: expectedRevision === undefined,
      };
    }
    if (expectedRevision !== undefined && (entries[index].revision ?? '') !== expectedRevision) {
      return {
        retained: pruneClosedTabs(entries, retention, now),
        droppedForSpace: 0,
        matched: false,
      };
    }
    await stores.history.delete(target);
    entries.splice(index, 1);
    return {
      retained: pruneClosedTabs(entries, retention, now),
      droppedForSpace: 0,
      matched: true,
    };
  });
}

export async function clearSharedHistoryArchiveId(db, archiveId, retention, now = Date.now()) {
  return db.runTransaction([STORE_HISTORY], 'readwrite', async stores => {
    const entries = await stores.history.getAll();
    let changed = false;
    for (let index = 0; index < entries.length; index += 1) {
      const entry = entries[index];
      if (entry.archive_id !== archiveId) continue;
      const { archive_id: _archiveId, ...rest } = entry;
      const updated = { ...rest, revision: crypto.randomUUID() };
      entries[index] = updated;
      await stores.history.put(updated);
      changed = true;
    }
    return { retained: pruneClosedTabs(entries, retention, now), droppedForSpace: 0, changed };
  });
}

export async function recoverPendingCloseTab(db, pendingSnapshot, previousWindowId, retention, now = Date.now()) {
  const closeToken = typeof pendingSnapshot?.close_token === 'string' && pendingSnapshot.close_token.length > 0
    ? pendingSnapshot.close_token
    : null;
  const provisionalCommitted = pendingSnapshot?.provisional_committed === true;

  if (closeToken !== null) {
    const healed = await db.runTransaction([STORE_HISTORY], 'readwrite', async stores => {
      const entries = await stores.history.getAll();
      const targetUuid = entryUuid(pendingSnapshot);
      const index = entries.findIndex(item =>
        item.close_token === closeToken
        && item.active_in_window !== true
        && (targetUuid == null || historyEntryId(item) === targetUuid));
      if (index !== -1) {
        const existing = { ...entries[index] };
        const formatIncomplete = isActiveFormatIncomplete(existing);
        delete existing.close_token;
        delete existing.close_window_id;
        delete existing.incomplete_body;
        if (formatIncomplete) {
          existing.incomplete_close = true;
        } else {
          delete existing.incomplete_close;
        }
        existing.revision = crypto.randomUUID();
        await stores.history.put(existing);
        entries[index] = existing;
        return {
          retained: pruneClosedTabs(entries, retention, now),
          droppedForSpace: 0,
          entryId: historyEntryId(existing),
          recoveredExisting: true,
        };
      }
      if (provisionalCommitted) {
        return {
          retained: pruneClosedTabs(entries, retention, now),
          droppedForSpace: 0,
          entryId: null,
          recoveredExisting: false,
        };
      }
      return null;
    });
    if (healed !== null) return healed;
  }

  if (provisionalCommitted) {
    const entries = await readSharedHistory(db);
    return {
      retained: pruneClosedTabs(entries, retention, now),
      droppedForSpace: 0,
      entryId: null,
      recoveredExisting: false,
    };
  }

  const {
    close_token: _tok,
    close_window_id: _closeWindowId,
    provisional_committed: _committed,
    ...recoverable
  } = pendingSnapshot;
  const formatIncomplete = closeToken !== null && isActiveFormatIncomplete(pendingSnapshot);
  const nextSnapshot = formatIncomplete
    ? { ...recoverable, incomplete_close: true }
    : recoverable;
  return {
    ...(await closeSharedHistoryTab(db, nextSnapshot, previousWindowId, retention, now)),
    recoveredExisting: false,
  };
}

export async function clearOrphanedCloseTokens(db, retention, now = Date.now()) {
  return db.runTransaction([STORE_HISTORY, STORE_META], 'readwrite', async stores => {
    const [entries, metaRecords] = await Promise.all([
      stores.history.getAll(),
      stores.meta.getAll(),
    ]);
    const activeWindowIds = extractActiveWindowIdsFromMeta(metaRecords, now);
    const healed = [];
    for (let index = 0; index < entries.length; index += 1) {
      const entry = entries[index];
      if (
        typeof entry.close_token === 'string'
        && entry.close_token.length > 0
        && typeof entry.close_window_id === 'string'
        && entry.close_window_id.length > 0
        && !activeWindowIds.has(entry.close_window_id)
      ) {
        const fromRevision = typeof entry.revision === 'string' ? entry.revision : '';
        const toRevision = crypto.randomUUID();
        const updated = { ...entry };
        const formatIncomplete = isActiveFormatIncomplete(updated);
        delete updated.close_token;
        delete updated.close_window_id;
        delete updated.incomplete_body;
        if (formatIncomplete) {
          updated.incomplete_close = true;
        } else {
          delete updated.incomplete_close;
        }
        updated.revision = toRevision;
        entries[index] = updated;
        await stores.history.put(updated);
        healed.push({ id: historyEntryId(updated), fromRevision, toRevision });
      }
    }
    return { retained: pruneClosedTabs(entries, retention, now), droppedForSpace: 0, healed };
  });
}

export async function releaseWindowHistory(db, windowId, retention, now = Date.now()) {
  return db.runTransaction([STORE_HISTORY], 'readwrite', async stores => {
    const entries = await stores.history.getAll();
    let changed = false;
    for (let index = 0; index < entries.length; index += 1) {
      const entry = entries[index];
      if (entry.owner_window_id === windowId && entry.active_in_window === true) {
        const updated = { ...entry, active_in_window: false, revision: crypto.randomUUID() };
        entries[index] = updated;
        await stores.history.put(updated);
        changed = true;
      }
    }
    return { retained: pruneClosedTabs(entries, retention, now), droppedForSpace: 0, changed };
  });
}

export async function reclaimWindowHistory(
  db,
  previousWindowId,
  windowId,
  openTabIds,
  retention,
  allowReclaimActive = false,
  now = Date.now(),
) {
  return db.runTransaction([STORE_HISTORY, STORE_META], 'readwrite', async stores => {
    const entries = await stores.history.getAll();
    if (!previousWindowId) {
      return { retained: pruneClosedTabs(entries, retention, now), droppedForSpace: 0, changed: false };
    }
    if (previousWindowId !== windowId) {
      const activeWindowIds = extractActiveWindowIdsFromMeta(await stores.meta.getAll(), now);
      if (activeWindowIds.has(previousWindowId)) {
        return {
          retained: pruneClosedTabs(entries, retention, now),
          droppedForSpace: 0,
          changed: false,
          skippedActiveWindow: true,
        };
      }
    }
    let changed = false;
    for (let index = 0; index < entries.length; index += 1) {
      const entry = entries[index];
      if (entry.owner_window_id === previousWindowId && (entry.active_in_window === false || allowReclaimActive)) {
        const uuid = entry.history_id ?? entry.uuid;
        const updated = { ...entry };
        if (uuid) updated.uuid = uuid;
        if (openTabIds.has(updated.owner_tab_id)) {
          updated.owner_window_id = windowId;
          updated.active_in_window = true;
        } else {
          delete updated.owner_window_id;
          delete updated.owner_tab_id;
          delete updated.active_in_window;
        }
        updated.revision = crypto.randomUUID();
        entries[index] = updated;
        await stores.history.put(updated);
        changed = true;
      }
    }
    return { retained: pruneClosedTabs(entries, retention, now), droppedForSpace: 0, changed };
  });
}

export async function transferOrRemoveRestoredHistory(
  db,
  id,
  restoredTabId,
  windowId,
  hasBeenRun,
  retention,
  expectedEntryJson = null,
  expectedRevision = null,
  allowInactiveActive = false,
  now = Date.now(),
) {
  const target = String(id);
  return db.runTransaction([STORE_HISTORY], 'readwrite', async stores => {
    const entries = await stores.history.getAll();
    const index = entries.findIndex(entry => historyEntryId(entry) === target);
    if (index === -1) {
      return { retained: pruneClosedTabs(entries, retention, now), droppedForSpace: 0, matched: false };
    }
    const entry = entries[index];
    const revisionMismatch = expectedRevision != null
      ? entry.revision !== expectedRevision
      : (expectedEntryJson != null && entry.revision != null);
    if (
      (entry.active_in_window === true && !allowInactiveActive)
      || revisionMismatch
      || (expectedEntryJson != null && JSON.stringify(entry) !== expectedEntryJson)
    ) {
      return { retained: pruneClosedTabs(entries, retention, now), droppedForSpace: 0, matched: false };
    }
    if (hasBeenRun) {
      const updated = { ...entry };
      const uuid = updated.history_id ?? updated.uuid;
      if (uuid) updated.uuid = uuid;
      updated.id = restoredTabId;
      updated.owner_window_id = windowId;
      updated.owner_tab_id = restoredTabId;
      updated.active_in_window = true;
      const hadIncompleteState = updated.incomplete_close === true
        || updated.incomplete_body === true
        || (typeof updated.close_token === 'string' && updated.close_token.length > 0);
      const preservedParts = incompletePartsList(
        inferIncompleteParts(hadIncompleteState ? { ...updated, incomplete_body: true } : updated),
      );
      const formatIncomplete = hadIncompleteState && isActiveFormatIncomplete(updated, preservedParts);
      delete updated.close_token;
      delete updated.close_window_id;
      delete updated.incomplete_close;
      if (formatIncomplete) {
        updated.incomplete_body = true;
      } else {
        delete updated.incomplete_body;
      }
      if (preservedParts.length > 0) {
        updated.incomplete_parts = preservedParts;
      } else {
        delete updated.incomplete_parts;
      }
      updated.revision = crypto.randomUUID();
      entries[index] = updated;
      await stores.history.put(updated);
    } else {
      await stores.history.delete(target);
      entries.splice(index, 1);
    }
    return {
      retained: pruneClosedTabs(entries, retention, now),
      droppedForSpace: 0,
      matched: true,
    };
  });
}

export function pickUnusedTabId(session, preferredId) {
  const tabs = session?.tabs ?? [];
  const usedIds = new Set(tabs.map(tab => tab.id));
  if (Number.isInteger(preferredId) && preferredId >= 0 && preferredId < 0xfffffffe && !usedIds.has(preferredId)) {
    return preferredId;
  }
  let candidate = Math.max(session?.next_tab_id ?? 0, ...tabs.map(tab => tab.id + 1), 0);
  while (usedIds.has(candidate) && candidate < 0xfffffffe) candidate += 1;
  return candidate;
}

export function historyRequestPreview(tab) {
  const { headers, body_format, url_encoded, multipart, text } = tab.request;
  const body = {
    json: tab.json_body,
    url_encoded,
    multi_part: multipart,
    text,
    binary: tab.attachment,
  }[body_format];
  return {
    headers: headers.rows.filter(({ name, enabled = true }) => enabled && name.trim())
      .map(({ name, value }) => `${name}: ${value}`).join('\n'),
    body_format,
    body,
  };
}

export function reconcileRestoredTabUuids(tabs, sharedEntries = [], previousWindowId = null, previousWindowActive = undefined) {
  const duplicatedLiveWindow = previousWindowActive === true
    || (previousWindowActive === undefined && Boolean(previousWindowId) && sharedEntries.some(entry =>
      entry.owner_window_id === previousWindowId && entry.active_in_window === true));
  const previousRunUuids = duplicatedLiveWindow || !previousWindowId
    ? null
    : new Map(
      sharedEntries
        .filter(entry => entry.owner_window_id === previousWindowId && (entry.active_in_window === false || previousWindowActive === false))
        .map(entry => [entry.owner_tab_id, entryUuid(entry)])
        .filter(([, uuid]) => Boolean(uuid)),
    );
  const allSharedUuids = new Set(sharedEntries.map(entryUuid).filter(Boolean));
  const seen = new Set();
  for (const tab of tabs) {
    const ownedByPrevTab = previousRunUuids?.get(tab.id) ?? null;
    let candidate = duplicatedLiveWindow ? null : (ownedByPrevTab ?? entryUuid(tab));
    if (!candidate || seen.has(candidate) || (candidate !== ownedByPrevTab && allSharedUuids.has(candidate))) {
      candidate = crypto.randomUUID();
      while (allSharedUuids.has(candidate) || seen.has(candidate)) {
        candidate = crypto.randomUUID();
      }
    }
    seen.add(candidate);
    tab.uuid = candidate;
  }
  return tabs;
}

export function tabRestoredIncompleteParts(
  tab,
  sharedEntries = [],
  previousWindowId = null,
  previousWindowActive = false,
  restoredAttachment = false,
) {
  let parts = inferIncompleteParts(tab, {
    attachmentFailed: Boolean(tab?.attachment && !restoredAttachment),
  });
  if (!previousWindowActive && previousWindowId && Array.isArray(sharedEntries)) {
    const matched = sharedEntries.find(entry =>
      entry.owner_window_id === previousWindowId
      && entry.owner_tab_id === tab?.id
      && (entry.incomplete_body === true || (Array.isArray(entry.incomplete_parts) && entry.incomplete_parts.length > 0)));
    if (matched) {
      parts = mergeIncompleteParts(parts, inferIncompleteParts(matched));
    }
  }
  return parts;
}

export function tabHasRestoredIncompleteBody(
  tab,
  sharedEntries = [],
  previousWindowId = null,
  previousWindowActive = false,
  restoredAttachment = false,
) {
  const parts = tabRestoredIncompleteParts(
    tab,
    sharedEntries,
    previousWindowId,
    previousWindowActive,
    restoredAttachment,
  );
  return parts.json || parts.binary;
}

export function reconcileLiveTabUuids(openTabs, sharedEntries = [], windowId = null) {
  const ownedBySelfTab = new Map();
  const allSharedUuids = new Set();
  for (const entry of sharedEntries) {
    const uuid = entryUuid(entry);
    if (!uuid) continue;
    allSharedUuids.add(uuid);
    if (
      entry.active_in_window === true
      && windowId
      && entry.owner_window_id === windowId
      && Number.isInteger(entry.owner_tab_id)
    ) {
      ownedBySelfTab.set(entry.owner_tab_id, uuid);
    }
  }
  const seen = new Set();
  const changes = [];
  for (const tab of openTabs) {
    const selfUuid = ownedBySelfTab.get(tab.id) ?? null;
    let next = selfUuid ?? entryUuid(tab);
    if (!next || seen.has(next) || (next !== selfUuid && allSharedUuids.has(next))) {
      next = crypto.randomUUID();
      while (allSharedUuids.has(next) || seen.has(next)) {
        next = crypto.randomUUID();
      }
    }
    seen.add(next);
    if (tab.uuid !== next) {
      tab.uuid = next;
      changes.push({ id: tab.id, uuid: next });
    }
  }
  return changes;
}
