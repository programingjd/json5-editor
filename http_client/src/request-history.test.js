import assert from 'node:assert/strict';
import test from 'node:test';
import {
  SHARED_HISTORY_KEY,
  appendSharedHistory,
  clearSharedHistoryArchiveId,
  closeSharedHistoryTab,
  historyEntryId,
  historyRequestPreview,
  isClosedTab,
  pickUnusedTabId,
  pruneClosedTabs,
  readSharedHistory,
  reclaimWindowHistory,
  releaseWindowHistory,
  removeSharedHistory,
  storeOpenTabsOnly,
  storeWorkspace,
  syncSharedRunHistory,
  transferOrRemoveRestoredHistory,
  upsertSharedRunHistory,
  visibleSharedHistory,
} from './request-history.js';

const day = 24 * 60 * 60 * 1000;
const active = { id: 4, request: { url: 'https://example.com/active' } };
const newest = { id: 3, closed_at: 10 * day };
const expired = { id: 1, closed_at: 8 * day };

test('the history preview uses the selected body format and the saved header rows', () => {
  const tab = {
    json_body: '{"draft":true}',
    request: {
      headers: {
        rows: [
          { name: 'Accept', value: '*/*' },
          { name: 'X-Disabled', value: 'skip', enabled: false },
          { name: '', value: 'ignored' },
        ],
      },
      body_format: 'multi_part',
      multipart: 'field=value',
    },
  };
  assert.deepEqual(historyRequestPreview(tab), {
    headers: 'Accept: */*',
    body_format: 'multi_part',
    body: 'field=value',
  });
});

test('entry limits keep the newest closed tabs; day limits expire by close time', () => {
  const recent = { id: 2, closed_at: 9.5 * day };
  const closed = [expired, newest, recent];
  const limits = { days: 2, entries: 1 };
  assert.deepEqual(pruneClosedTabs(closed, { ...limits, mode: 'entries' }, 10 * day), [newest]);
  assert.deepEqual(pruneClosedTabs(closed, { ...limits, mode: 'days' }, 10 * day), [newest, recent]);
  assert.deepEqual(pruneClosedTabs(closed, { ...limits, mode: 'days', days: 0 }, 10 * day), []);
});

test('a tab is stored once and closing it moves the same id into history', () => {
  let stored;
  const storage = { setItem: (_key, value) => { stored = JSON.parse(value); } };
  const policy = { mode: 'entries', entries: 20 };
  const workspace = { active_tab: 4, next_tab_id: 5, tabs: [active] };
  const oldSnapshot = { ...active, closed_at: 1 };
  storeWorkspace(storage, 'workspace', workspace, [newest, oldSnapshot], policy);
  assert.deepEqual(stored.tabs, [active, newest]);
  assert.deepEqual(stored.tabs.filter(isClosedTab), [newest]);

  const closed = { ...active, closed_at: newest.closed_at + 1 };
  const next = { id: 5 };
  storeWorkspace(storage, 'workspace', { active_tab: 5, next_tab_id: 6, tabs: [next] },
    [newest, closed], { mode: 'entries', entries: 1 });
  assert.deepEqual(stored.tabs, [next, closed]);
  assert.equal(stored.next_tab_id, 6);
});

test('storage pressure sheds closed history before active tabs or attachments', () => {
  let stored;
  const attachment = { name: 'request.bin' };
  const withAttachment = { ...active, attachment };
  const storage = { setItem: (_key, value) => {
    const workspace = JSON.parse(value);
    if (workspace.tabs.length > 2) {
      const error = new Error('Full');
      error.name = 'QuotaExceededError';
      throw error;
    }
    stored = workspace;
  } };
  const result = storeWorkspace(storage, 'workspace', { tabs: [withAttachment] },
    [newest, expired], { mode: 'entries', entries: 20 });
  assert.deepEqual(stored.tabs, [withAttachment, newest]);
  assert.equal(result.droppedForSpace, 1);
  assert.equal(result.omittedAttachments, false);
});

function createMemoryStorage(quotaBytes = Infinity) {
  const store = new Map();
  return {
    getItem: key => (store.has(key) ? store.get(key) : null),
    setItem: (key, value) => {
      if (value.length > quotaBytes) {
        const error = new Error('Full');
        error.name = 'QuotaExceededError';
        throw error;
      }
      store.set(key, value);
    },
    removeItem: key => store.delete(key),
  };
}

test('shared history isolates entries from open tabs and clears deleted archives', () => {
  const local = createMemoryStorage();
  const sessionA = createMemoryStorage();
  const sessionB = createMemoryStorage();
  const policy = { mode: 'entries', entries: 20 };

  storeOpenTabsOnly(sessionA, 'open', {
    active_tab: 0,
    next_tab_id: 1,
    tabs: [{ id: 0, name: 'Tab A', archive_id: 'arch-1', request: { url: 'https://a.example' } }],
  });
  storeOpenTabsOnly(sessionB, 'open', {
    active_tab: 0,
    next_tab_id: 2,
    tabs: [
      { id: 0, name: 'Tab B 0', request: { url: 'https://b0.example' } },
      { id: 1, name: 'Tab B 1', request: { url: 'https://b1.example' } },
    ],
  });

  // Closing id: 0 in Tab A writes to shared history with a unique history_id.
  appendSharedHistory(local, SHARED_HISTORY_KEY, {
    id: 0,
    name: 'Closed from A',
    archive_id: 'arch-1',
    closed_at: 1000,
    request: { url: 'https://a.example' },
  }, policy);
  appendSharedHistory(local, SHARED_HISTORY_KEY, {
    id: 0,
    name: 'Closed from B',
    closed_at: 2000,
    request: { url: 'https://b0.example' },
  }, policy);

  const history = readSharedHistory(local, SHARED_HISTORY_KEY);
  assert.equal(history.length, 2);
  assert.notEqual(historyEntryId(history[0]), historyEntryId(history[1]));

  // Tab B can restore Tab A's id: 0 without colliding with Tab B's open id: 0 or 1.
  const tabBSession = JSON.parse(sessionB.getItem('open'));
  assert.equal(pickUnusedTabId(tabBSession, history[1].id), 2);
  assert.equal(pickUnusedTabId({ active_tab: 0, next_tab_id: 1, tabs: [] }, 0), 0);

  clearSharedHistoryArchiveId(local, SHARED_HISTORY_KEY, 'arch-1', policy);
  assert.equal(readSharedHistory(local, SHARED_HISTORY_KEY).find(e => e.name === 'Closed from A').archive_id, undefined);

  removeSharedHistory(local, SHARED_HISTORY_KEY, historyEntryId(history[0]), policy);
  assert.deepEqual(readSharedHistory(local, SHARED_HISTORY_KEY).map(e => e.name), ['Closed from A']);

  // Tab B's session storage stayed isolated and contains no closed history rows.
  assert.deepEqual(JSON.parse(sessionB.getItem('open')).tabs.map(t => t.name), ['Tab B 0', 'Tab B 1']);
});

test('storeOpenTabsOnly omits attachments when session storage hits quota', () => {
  const storage = createMemoryStorage(120);
  const tabWithAttachment = { id: 0, attachment: { name: 'big.bin', data: 'x'.repeat(200) } };
  const result = storeOpenTabsOnly(storage, 'open', { active_tab: 0, tabs: [tabWithAttachment] });
  assert.equal(result.omittedAttachments, true);
  assert.equal(JSON.parse(storage.getItem('open')).tabs[0].attachment, undefined);
});

test('run open tabs participate in other windows history without duplicating locally and persist on close', () => {
  const local = createMemoryStorage();
  const policy = { mode: 'entries', entries: 20 };
  const winA = 'window-a';
  const winB = 'window-b';
  const winC = 'window-c';

  const runTab = {
    id: 0,
    name: 'Auth check',
    json_body: '{"v":1}',
    request: { method: 'POST', url: 'https://api.example/auth', last_run_at: 1000 },
  };
  upsertSharedRunHistory(local, SHARED_HISTORY_KEY, runTab, winA, policy, 1000);

  // Visible to Window B, hidden from Window A (which already has tab 0 open).
  assert.deepEqual(
    visibleSharedHistory(readSharedHistory(local, SHARED_HISTORY_KEY), winB, new Set([0])).map(e => e.name),
    ['Auth check'],
  );
  assert.deepEqual(
    visibleSharedHistory(readSharedHistory(local, SHARED_HISTORY_KEY), winA, new Set([0])),
    [],
  );

  // Editing an already-run open tab syncs in place; re-running updates closed_at in place.
  syncSharedRunHistory(local, SHARED_HISTORY_KEY, [
    { ...runTab, json_body: '{"v":2}', name: undefined },
    { id: 1, name: 'Unrun draft', request: { method: 'GET', url: 'https://unrun.example' } },
  ], winA, policy);
  upsertSharedRunHistory(local, SHARED_HISTORY_KEY, {
    ...runTab,
    name: undefined,
    json_body: '{"v":2}',
  }, winA, policy, 2000);
  const afterSync = readSharedHistory(local, SHARED_HISTORY_KEY);
  assert.equal(afterSync.length, 1);
  assert.equal(afterSync[0].name, undefined);
  assert.equal(afterSync[0].json_body, '{"v":2}');
  assert.equal(afterSync[0].closed_at, 2000);

  // Closing Window A leaves the run tab in History for Window B; Window A F5 reload reclaims it.
  releaseWindowHistory(local, SHARED_HISTORY_KEY, winA, policy);
  const afterRelease = readSharedHistory(local, SHARED_HISTORY_KEY);
  assert.equal(afterRelease[0].active_in_window, false);
  assert.deepEqual(
    visibleSharedHistory(afterRelease, winB, new Set()).map(e => e.json_body),
    ['{"v":2}'],
  );

  // Reloading Window A with open tab 0 reclaims under new winA2 without touching un-restored tabs.
  const winA2 = 'window-a-reloaded';
  reclaimWindowHistory(local, SHARED_HISTORY_KEY, winA, winA2, new Set([0]), policy);
  assert.deepEqual(visibleSharedHistory(readSharedHistory(local, SHARED_HISTORY_KEY), winA2, new Set([0])), []);
  assert.equal(visibleSharedHistory(readSharedHistory(local, SHARED_HISTORY_KEY), winB, new Set()).length, 1);

  // Duplicating tab A into winB while winA2 is still open (active_in_window: true) does not steal winA2 ownership.
  reclaimWindowHistory(local, SHARED_HISTORY_KEY, winA2, winB, new Set([0]), policy);
  assert.equal(readSharedHistory(local, SHARED_HISTORY_KEY)[0].owner_window_id, winA2);

  // Closing the internal tab inside winA2 converts the same entry cleanly without duplicates.
  closeSharedHistoryTab(local, SHARED_HISTORY_KEY, {
    ...runTab,
    name: 'Closed version',
    closed_at: 3000,
  }, winA2, policy);
  const afterInternalClose = readSharedHistory(local, SHARED_HISTORY_KEY);
  assert.equal(afterInternalClose.length, 1);
  assert.equal(afterInternalClose[0].active_in_window, undefined);
  assert.equal(visibleSharedHistory(afterInternalClose, winA2, new Set()).length, 1);

  // Restoring that closed run entry in winB transfers ownership to winB (hidden locally, visible to winC).
  const id = historyEntryId(afterInternalClose[0]);
  transferOrRemoveRestoredHistory(local, SHARED_HISTORY_KEY, id, 2, winB, true, policy);
  assert.deepEqual(visibleSharedHistory(readSharedHistory(local, SHARED_HISTORY_KEY), winB, new Set([0, 2])), []);
  assert.equal(visibleSharedHistory(readSharedHistory(local, SHARED_HISTORY_KEY), winC, new Set()).length, 1);

  // Deleting an open run tab removes it, and passive sync does not resurrect it until re-run.
  removeSharedHistory(local, SHARED_HISTORY_KEY, id, policy);
  syncSharedRunHistory(local, SHARED_HISTORY_KEY, [{ ...runTab, id: 2 }], winB, policy);
  assert.equal(readSharedHistory(local, SHARED_HISTORY_KEY).length, 0);

  // Restoring a closed unrun tab removes it from History.
  appendSharedHistory(local, SHARED_HISTORY_KEY, {
    id: 3,
    name: 'Closed unrun',
    closed_at: 4000,
    request: { method: 'GET', url: 'https://unrun.example' },
  }, policy);
  const unrunId = historyEntryId(readSharedHistory(local, SHARED_HISTORY_KEY)[0]);
  transferOrRemoveRestoredHistory(local, SHARED_HISTORY_KEY, unrunId, 4, winC, false, policy);
  assert.equal(readSharedHistory(local, SHARED_HISTORY_KEY).length, 0);
});

test('closing every open tab persists an empty workspace alongside closed history', () => {
  const storage = createMemoryStorage();
  const policy = { mode: 'entries', entries: 20 };
  const emptyWorkspace = { active_tab: null, next_tab_id: 5, tabs: [] };

  storeWorkspace(storage, 'workspace', emptyWorkspace, [newest], policy);
  const combined = JSON.parse(storage.getItem('workspace'));
  assert.equal(combined.active_tab, null);
  assert.equal(combined.next_tab_id, 5);
  assert.deepEqual(combined.tabs, [newest]);

  storeOpenTabsOnly(storage, 'open-tabs', emptyWorkspace);
  assert.deepEqual(JSON.parse(storage.getItem('open-tabs')), emptyWorkspace);
});
