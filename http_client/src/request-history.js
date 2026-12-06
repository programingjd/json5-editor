const DAY_MS = 24 * 60 * 60 * 1000;
export const SHARED_HISTORY_KEY = 'json5-http-client.closed-history.v1';

export function isClosedTab(tab) {
  return Number.isFinite(tab.closed_at);
}

export function historyEntryId(entry) {
  return String(entry.history_id ?? entry.id);
}

export function pruneClosedTabs(closed, retention, now = Date.now()) {
  const ordered = [...closed].sort((a, b) =>
    b.closed_at - a.closed_at
    || (b.id ?? 0) - (a.id ?? 0)
    || String(b.history_id ?? '').localeCompare(String(a.history_id ?? '')));
  const limit = retention[retention.mode];
  if (limit === 0) return [];
  if (retention.mode === 'entries') return ordered.slice(0, limit);
  const cutoff = now - limit * DAY_MS;
  return ordered.filter(tab => tab.closed_at > cutoff);
}

export function readSharedHistory(storage, key = SHARED_HISTORY_KEY) {
  const raw = storage.getItem(key);
  if (!raw) return [];
  const entries = JSON.parse(raw);
  if (!Array.isArray(entries)) throw new Error('Invalid closed history storage');
  return entries;
}

export function writeSharedHistory(storage, key, closed, retention) {
  const retained = pruneClosedTabs(closed, retention);
  const requestedSize = retained.length;
  for (;;) {
    try {
      storage.setItem(key, JSON.stringify(retained));
      return { retained, droppedForSpace: requestedSize - retained.length };
    } catch (error) {
      if (error.name !== 'QuotaExceededError' || !retained.length) throw error;
      retained.length = Math.floor(retained.length / 2);
    }
  }
}

export function appendSharedHistory(storage, key, entry, retention) {
  const entries = readSharedHistory(storage, key);
  const history_id = entry.history_id ?? crypto.randomUUID();
  entries.push({ ...entry, history_id });
  return writeSharedHistory(storage, key, entries, retention);
}

export function removeSharedHistory(storage, key, id, retention) {
  const target = String(id);
  const entries = readSharedHistory(storage, key).filter(entry => historyEntryId(entry) !== target);
  return writeSharedHistory(storage, key, entries, retention);
}

export function clearSharedHistoryArchiveId(storage, key, archiveId, retention) {
  const entries = readSharedHistory(storage, key);
  let changed = false;
  for (const entry of entries) {
    if (entry.archive_id === archiveId) {
      delete entry.archive_id;
      changed = true;
    }
  }
  if (!changed) return { retained: pruneClosedTabs(entries, retention), droppedForSpace: 0 };
  return writeSharedHistory(storage, key, entries, retention);
}

export function visibleSharedHistory(entries, windowId, openTabIds) {
  return entries.filter(entry => !(
    entry.owner_window_id === windowId
    && entry.active_in_window === true
    && openTabIds.has(entry.owner_tab_id)
  ));
}

export function upsertSharedRunHistory(storage, key, snapshot, windowId, retention, now = Date.now()) {
  const entries = readSharedHistory(storage, key);
  const index = entries.findIndex(entry =>
    entry.owner_window_id === windowId
    && entry.owner_tab_id === snapshot.id
    && entry.active_in_window === true);
  const existing = index !== -1 ? entries[index] : undefined;
  const next = {
    ...snapshot,
    history_id: existing?.history_id ?? snapshot.history_id ?? crypto.randomUUID(),
    owner_window_id: windowId,
    owner_tab_id: snapshot.id,
    active_in_window: true,
    closed_at: now,
  };
  if (index !== -1) entries[index] = next;
  else entries.push(next);
  return writeSharedHistory(storage, key, entries, retention);
}

export function syncSharedRunHistory(storage, key, activeTabs, windowId, retention) {
  const entries = readSharedHistory(storage, key);
  const tabsById = new Map(activeTabs.map(tab => [tab.id, tab]));
  let changed = false;
  for (let index = 0; index < entries.length; index += 1) {
    const entry = entries[index];
    if (entry.owner_window_id !== windowId || entry.active_in_window !== true) continue;
    const tab = tabsById.get(entry.owner_tab_id);
    if (!tab) continue;
    const updated = {
      ...tab,
      history_id: entry.history_id,
      owner_window_id: entry.owner_window_id,
      owner_tab_id: entry.owner_tab_id,
      active_in_window: true,
      closed_at: entry.closed_at,
    };
    if (JSON.stringify(entry) !== JSON.stringify(updated)) {
      entries[index] = updated;
      changed = true;
    }
  }
  if (!changed) return { retained: pruneClosedTabs(entries, retention), droppedForSpace: 0 };
  return writeSharedHistory(storage, key, entries, retention);
}

export function closeSharedHistoryTab(storage, key, closedSnapshot, windowId, retention) {
  const entries = readSharedHistory(storage, key);
  const index = entries.findIndex(entry =>
    entry.owner_window_id === windowId
    && entry.owner_tab_id === closedSnapshot.id
    && entry.active_in_window === true);
  const existing = index !== -1 ? entries[index] : undefined;
  const {
    owner_window_id: _windowId,
    owner_tab_id: _tabId,
    active_in_window: _active,
    ...snapshot
  } = closedSnapshot;
  const closed = {
    ...snapshot,
    history_id: existing?.history_id ?? snapshot.history_id ?? crypto.randomUUID(),
  };
  if (index !== -1) entries[index] = closed;
  else entries.push(closed);
  return writeSharedHistory(storage, key, entries, retention);
}

export function releaseWindowHistory(storage, key, windowId, retention) {
  const entries = readSharedHistory(storage, key);
  let changed = false;
  for (const entry of entries) {
    if (entry.owner_window_id === windowId && entry.active_in_window === true) {
      entry.active_in_window = false;
      changed = true;
    }
  }
  if (!changed) return { retained: pruneClosedTabs(entries, retention), droppedForSpace: 0 };
  return writeSharedHistory(storage, key, entries, retention);
}

export function reclaimWindowHistory(storage, key, previousWindowId, windowId, openTabIds, retention) {
  const entries = readSharedHistory(storage, key);
  if (!previousWindowId) return { retained: pruneClosedTabs(entries, retention), droppedForSpace: 0 };
  let changed = false;
  for (const entry of entries) {
    if (entry.owner_window_id === previousWindowId && entry.active_in_window === false) {
      if (openTabIds.has(entry.owner_tab_id)) {
        entry.owner_window_id = windowId;
        entry.active_in_window = true;
      } else {
        delete entry.owner_window_id;
        delete entry.owner_tab_id;
        delete entry.active_in_window;
      }
      changed = true;
    }
  }
  if (!changed) return { retained: pruneClosedTabs(entries, retention), droppedForSpace: 0 };
  return writeSharedHistory(storage, key, entries, retention);
}

export function transferOrRemoveRestoredHistory(storage, key, id, restoredTabId, windowId, hasBeenRun, retention) {
  const target = String(id);
  const entries = readSharedHistory(storage, key);
  const index = entries.findIndex(entry => historyEntryId(entry) === target);
  if (index === -1) return { retained: pruneClosedTabs(entries, retention), droppedForSpace: 0 };
  const entry = entries[index];
  if (entry.active_in_window === true) {
    return { retained: pruneClosedTabs(entries, retention), droppedForSpace: 0 };
  }
  if (hasBeenRun) {
    entry.id = restoredTabId;
    entry.owner_window_id = windowId;
    entry.owner_tab_id = restoredTabId;
    entry.active_in_window = true;
  } else {
    entries.splice(index, 1);
  }
  return writeSharedHistory(storage, key, entries, retention);
}

export function storeOpenTabsOnly(storage, key, workspace) {
  let active = workspace.tabs;
  let omittedAttachments = false;
  for (;;) {
    try {
      storage.setItem(key, JSON.stringify({ ...workspace, tabs: active }));
      return { omittedAttachments };
    } catch (error) {
      if (error.name === 'QuotaExceededError' && !omittedAttachments && active.some(tab => tab.attachment)) {
        active = active.map(({ attachment, ...tab }) => tab);
        omittedAttachments = true;
      } else {
        throw error;
      }
    }
  }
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

export function storeWorkspace(storage, key, workspace, closed, retention) {
  const activeIds = new Set(workspace.tabs.map(tab => tab.id));
  const retained = pruneClosedTabs(closed.filter(tab => !activeIds.has(tab.id)), retention);
  let active = workspace.tabs;
  let omittedAttachments = false;
  const requestedHistorySize = retained.length;
  for (;;) {
    try {
      storage.setItem(key, JSON.stringify({ ...workspace, tabs: [...active, ...retained] }));
      return { retained, droppedForSpace: requestedHistorySize - retained.length, omittedAttachments };
    } catch (error) {
      if (error.name !== 'QuotaExceededError') throw error;
      if (retained.length) {
        retained.length = Math.floor(retained.length / 2);
      } else if (!omittedAttachments && active.some(tab => tab.attachment)) {
        active = active.map(({ attachment, ...tab }) => tab);
        omittedAttachments = true;
      } else {
        throw error;
      }
    }
  }
}
