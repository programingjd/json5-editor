const DAY_MS = 24 * 60 * 60 * 1000;

export function isClosedTab(tab) {
  return Number.isFinite(tab.closed_at);
}

export function pruneClosedTabs(closed, retention, now = Date.now()) {
  const ordered = [...closed].sort((a, b) => b.closed_at - a.closed_at || b.id - a.id);
  const limit = retention[retention.mode];
  if (limit === 0) return [];
  if (retention.mode === 'entries') return ordered.slice(0, limit);
  const cutoff = now - limit * DAY_MS;
  return ordered.filter(tab => tab.closed_at > cutoff);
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
