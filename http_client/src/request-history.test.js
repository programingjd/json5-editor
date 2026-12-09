import assert from 'node:assert/strict';
import test from 'node:test';
import { removeArchivedRequest } from './request-archive.js';
import { DB_NAME, STORE_ARCHIVE, STORE_HISTORY } from './request-db.js';
import {
  ACTIVE_WINDOW_REFRESH_MS,
  ACTIVE_WINDOW_TTL_MS,
  clearOrphanedCloseTokens,
  clearSharedHistory,
  closeSharedHistoryTab,
  deleteOpenTabsSnapshotIfInactive,
  historyEntryId,
  historyRequestPreview,
  inferIncompleteParts,
  isActiveFormatIncomplete,
  isWindowActive,
  isWindowLockHeld,
  markSharedHistoryCloseFailed,
  markWindowActive,
  markWindowInactive,
  patchSharedHistoryEntryWithRevision,
  pickUnusedTabId,
  pruneClosedTabs,
  pruneInactiveOpenTabs,
  pruneSharedHistory,
  readActiveWindowIds,
  readOpenTabsSnapshot,
  readSharedHistory,
  reconcileLiveTabUuids,
  reconcileRestoredTabUuids,
  reclaimWindowHistory,
  recoverPendingCloseTab,
  releaseWindowHistory,
  removeSharedHistory,
  setWindowLocks,
  syncSharedRunHistory,
  tabRestoredIncompleteParts,
  transferOrRemoveRestoredHistory,
  upsertSharedRunHistory,
  visibleSharedHistory,
  windowLockName,
  writeOpenTabsSnapshot,
} from './request-history.js';
import {
  EXPORT_FORMAT,
  EXPORT_VERSION,
  RECOVERED_INCOMPLETE_HISTORY_ERROR,
  commitImportToDatabase,
  createIncompleteBodyTracker,
  exportEntriesToPayload,
  findAffectedCloseFailure,
  parseImportPayload,
  resolveArchiveBody,
  resolveSearchTabSnapshot,
} from './request-transfer.js';
import { createTestDatabase as makeDb, seedHistory } from './test-idb.js';

const day = 86_400_000;

test('the history preview uses the selected body format and the saved header rows', () => {
  const base = {
    headers: {
      rows: [
        { name: 'Accept', value: 'application/json', enabled: true },
        { name: 'X-Ignored', value: 'off', enabled: false },
        { name: '   ', value: 'blank' },
      ],
    },
    url_encoded: 'a=1&b=2',
    multipart: 'name=file',
    text: 'hello',
  };
  assert.deepEqual(
    historyRequestPreview({ request: { ...base, body_format: 'json' }, json_body: '{"a":1}' }),
    { headers: 'Accept: application/json', body_format: 'json', body: '{"a":1}' },
  );
  assert.deepEqual(
    historyRequestPreview({
      request: { ...base, body_format: 'binary' },
      attachment: { name: 'upload.bin', type: 'application/octet-stream', blob: new Blob([new Uint8Array([1])]) },
    }),
    {
      headers: 'Accept: application/json',
      body_format: 'binary',
      body: { name: 'upload.bin', type: 'application/octet-stream', blob: new Blob([new Uint8Array([1])]) },
    },
  );
  assert.deepEqual(historyRequestPreview({ request: { ...base, body_format: 'url_encoded' } }).body, 'a=1&b=2');
  assert.deepEqual(historyRequestPreview({ request: { ...base, body_format: 'no_body' } }).body, undefined);
});

test('entry limits keep the newest closed tabs; day limits expire by close time', () => {
  const now = 10 * day;
  const newest = { id: 1, closed_at: now - 1000 };
  const older = { id: 2, closed_at: now - 2 * day };
  const expired = { id: 3, closed_at: now - 8 * day };
  assert.deepEqual(pruneClosedTabs([older, expired, newest], { mode: 'entries', entries: 2 }, now), [newest, older]);
  assert.deepEqual(pruneClosedTabs([older, expired, newest], { mode: 'days', days: 7 }, now), [newest, older]);
  assert.deepEqual(pruneClosedTabs([newest], { mode: 'entries', entries: 0 }, now), []);
});

test('shared history isolates entries from open tabs, clears deleted archives, and propagates IDB errors', async () => {
  const { idb, db } = makeDb();
  const policy = { mode: 'entries', entries: 20 };

  await writeOpenTabsSnapshot(db, 'win-a', {
    active_tab: 0,
    next_tab_id: 1,
    tabs: [{ id: 0, name: 'Tab A', archive_id: 'arch-1', request: { url: 'https://a.example' } }],
  });
  await writeOpenTabsSnapshot(db, 'win-b', {
    active_tab: 0,
    next_tab_id: 2,
    tabs: [
      { id: 0, name: 'Tab B 0', request: { url: 'https://b0.example' } },
      { id: 1, name: 'Tab B 1', request: { url: 'https://b1.example' } },
    ],
  });

  await closeSharedHistoryTab(db, {
    id: 0,
    name: 'Closed from A',
    archive_id: 'arch-1',
    closed_at: 1000,
    request: { url: 'https://a.example', last_run_at: 900 },
  }, 'win-a', policy);
  await closeSharedHistoryTab(db, {
    id: 0,
    name: 'Closed from B',
    closed_at: 2000,
    request: { url: 'https://b0.example', last_run_at: 1900 },
  }, 'win-b', policy);

  const history = await readSharedHistory(db);
  assert.equal(history.length, 2);
  assert.notEqual(historyEntryId(history[0]), historyEntryId(history[1]));

  const tabBSession = await readOpenTabsSnapshot(db, 'win-b');
  assert.equal(pickUnusedTabId(tabBSession, history[1].id), 2);
  assert.equal(pickUnusedTabId({ active_tab: 0, next_tab_id: 1, tabs: [] }, 0), 0);

  await db.runTransaction([STORE_ARCHIVE], 'readwrite', stores => stores.archive.put({ id: 'arch-1', request: {} }));
  await removeArchivedRequest(db, 'arch-1');
  assert.equal(
    (await readSharedHistory(db)).find(e => e.name === 'Closed from A').archive_id,
    undefined,
  );

  const bEntry = history.find(e => e.name === 'Closed from B');
  await removeSharedHistory(db, historyEntryId(bEntry));
  assert.deepEqual((await readSharedHistory(db)).map(e => e.name), ['Closed from A']);
  assert.deepEqual(tabBSession.tabs.map(t => t.name), ['Tab B 0', 'Tab B 1']);

  idb.setFailRead(new Error('History read failed'));
  await assert.rejects(() => readSharedHistory(db), /History read failed/);
  idb.setFailRead(null);
});

test('writeOpenTabsSnapshot fails strictly on quota and inactive snapshots are pruned', async () => {
  const { idb, db } = makeDb({ quotaBytes: 500 });
  const bigBlob = new Blob([new Uint8Array(1000)], { type: 'application/octet-stream' });
  const tabWithAttachment = { id: 0, attachment: { name: 'big.bin', type: 'application/octet-stream', last_modified: 1000, blob: bigBlob } };
  const plainTab = { id: 1, name: 'Plain' };

  await assert.rejects(
    writeOpenTabsSnapshot(db, 'win-q', { active_tab: 0, tabs: [tabWithAttachment, plainTab] }, [], 1000),
    error => error.name === 'QuotaExceededError',
  );
  assert.equal(await readOpenTabsSnapshot(db, 'win-q'), undefined);
  idb.setQuota(Infinity);
  await writeOpenTabsSnapshot(db, 'win-q', { active_tab: 0, tabs: [plainTab] }, [], 1000);
  assert.deepEqual(tabRestoredIncompleteParts({ ...plainTab, incomplete_parts: ['binary'] }), { json: false, binary: true });

  // Deleting & pruning inactive open_tabs cleans stale crashed snapshots while keeping active ones.
  await writeOpenTabsSnapshot(db, 'win-active', { active_tab: 0, tabs: [plainTab] }, [], 1000 + 9 * day);
  await markWindowActive(db, 'win-active', 1000 + 9 * day);
  const pruned = await pruneInactiveOpenTabs(db, 'win-current', 1000 + 9 * day);
  assert.deepEqual(pruned, ['win-q']);
  assert.equal(await readOpenTabsSnapshot(db, 'win-q'), undefined);
  assert.equal((await readOpenTabsSnapshot(db, 'win-active')).tabs.length, 1);
});

test('run open tabs participate in other windows history without duplicating locally and persist on close', async () => {
  const { db } = makeDb();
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
  await upsertSharedRunHistory(db, runTab, winA, policy, 1000);

  assert.deepEqual(
    visibleSharedHistory(await readSharedHistory(db), winB, new Set([0])).map(e => e.name),
    ['Auth check'],
  );
  assert.deepEqual(
    visibleSharedHistory(await readSharedHistory(db), winA, new Set([0])),
    [],
  );

  await syncSharedRunHistory(db, [
    { ...runTab, json_body: '{"v":2}', name: undefined },
    { id: 1, name: 'Unrun draft', request: { method: 'GET', url: 'https://unrun.example' } },
  ], winA, policy);
  await upsertSharedRunHistory(db, {
    ...runTab,
    name: undefined,
    json_body: '{"v":2}',
  }, winA, policy, 2000);
  const afterSync = await readSharedHistory(db);
  assert.equal(afterSync.length, 1);
  assert.equal(afterSync[0].name, undefined);
  assert.equal(afterSync[0].json_body, '{"v":2}');
  assert.equal(afterSync[0].closed_at, 2000);

  await releaseWindowHistory(db, winA);
  const afterRelease = await readSharedHistory(db);
  assert.equal(afterRelease[0].active_in_window, false);
  assert.deepEqual(visibleSharedHistory(afterRelease, winB, new Set()).map(e => e.json_body), ['{"v":2}']);

  const winA2 = 'window-a-reloaded';
  await reclaimWindowHistory(db, winA, winA2, new Set([0]));
  assert.deepEqual(visibleSharedHistory(await readSharedHistory(db), winA2, new Set([0])), []);
  assert.equal(visibleSharedHistory(await readSharedHistory(db), winB, new Set()).length, 1);

  await reclaimWindowHistory(db, winA2, winB, new Set([0]));
  assert.equal((await readSharedHistory(db))[0].owner_window_id, winA2);

  await closeSharedHistoryTab(db, { ...runTab, name: 'Closed version', closed_at: 3000 }, winA2, policy);
  const afterInternalClose = await readSharedHistory(db);
  assert.equal(afterInternalClose.length, 1);
  assert.equal(afterInternalClose[0].active_in_window, undefined);
  assert.equal(visibleSharedHistory(afterInternalClose, winA2, new Set()).length, 1);

  const id = historyEntryId(afterInternalClose[0]);
  await transferOrRemoveRestoredHistory(db, id, { tabId: 2, windowId: winB, hasBeenRun: true });
  assert.deepEqual(visibleSharedHistory(await readSharedHistory(db), winB, new Set([0, 2])), []);
  assert.equal(visibleSharedHistory(await readSharedHistory(db), winC, new Set()).length, 1);

  await removeSharedHistory(db, id);
  await syncSharedRunHistory(db, [{ ...runTab, id: 2 }], winB, policy);
  assert.equal((await readSharedHistory(db)).length, 0);
});

test('open-tab uuid propagates through run history, close, restore, and visibleSharedHistory', async () => {
  const { db } = makeDb();
  const policy = { mode: 'entries', entries: 20 };
  const tabUuid = '00000000-0000-4000-8000-0000000000a1';
  const snapshot = {
    id: 0,
    uuid: tabUuid,
    name: 'Open sent',
    request: { method: 'GET', url: 'https://api.example/v1', last_run_at: 500 },
  };

  await upsertSharedRunHistory(db, snapshot, 'win-a', policy, 500);
  let stored = await readSharedHistory(db);
  assert.equal(stored.length, 1);
  assert.equal(stored[0].uuid, tabUuid);
  assert.equal(stored[0].history_id, tabUuid);
  assert.deepEqual(visibleSharedHistory(stored, 'win-other', new Set(), new Set([tabUuid])), []);

  await closeSharedHistoryTab(db, { ...snapshot, closed_at: 1000 }, 'win-a', policy);
  stored = await readSharedHistory(db);
  assert.equal(stored[0].active_in_window, undefined);

  await transferOrRemoveRestoredHistory(db, tabUuid, { tabId: 3, windowId: 'win-b', hasBeenRun: true });
  stored = await readSharedHistory(db);
  assert.equal(stored[0].owner_tab_id, 3);
  assert.equal(stored[0].owner_window_id, 'win-b');

  await releaseWindowHistory(db, 'win-b');
  await reclaimWindowHistory(db, 'win-b', 'win-b2', new Set());
  const collidingClose = await closeSharedHistoryTab(db, {
    id: 0,
    uuid: tabUuid,
    name: 'Distinct closed copy',
    closed_at: 2000,
    request: { method: 'GET', url: 'https://api.example/v2', last_run_at: 1500 },
  }, 'win-other', policy);
  stored = await readSharedHistory(db);
  assert.equal(stored.length, 2);
  assert.notEqual(collidingClose.entryId, tabUuid);
  assert.equal(stored.find(entry => historyEntryId(entry) === tabUuid).name, 'Open sent');
  assert.equal(stored.find(entry => historyEntryId(entry) === collidingClose.entryId).name, 'Distinct closed copy');
});

test('cross-window import and run/close never overwrite unowned inactive duplicate uuids', async () => {
  const { db } = makeDb();
  const policy = { mode: 'entries', entries: 20 };
  const sharedUuid = '00000000-0000-4000-8000-0000000000aa';

  await seedHistory(db, [{
    id: 0,
    uuid: sharedUuid,
    history_id: sharedUuid,
    name: 'Imported or reopened in B',
    closed_at: 1000,
    request: { method: 'GET', url: 'https://api.example/unsaved' },
  }]);

  const ran = await upsertSharedRunHistory(db, {
    id: 3,
    uuid: sharedUuid,
    name: 'Live run',
    request: { method: 'POST', url: 'https://api.example/unsaved', last_run_at: 2000 },
  }, 'win-a', policy, 2000);
  assert.notEqual(ran.entryId, sharedUuid);
  let stored = await readSharedHistory(db);
  assert.equal(stored.length, 2);

  await closeSharedHistoryTab(db, {
    id: 3,
    uuid: sharedUuid,
    name: 'Closed in win-a',
    closed_at: 3000,
    request: { method: 'POST', url: 'https://api.example/unsaved', last_run_at: 2000 },
  }, 'win-a', policy);
  stored = await readSharedHistory(db);
  assert.equal(stored.length, 2);
  assert.equal(stored.find(entry => historyEntryId(entry) === sharedUuid).name, 'Imported or reopened in B');
  assert.equal(stored.find(entry => historyEntryId(entry) === ran.entryId).name, 'Closed in win-a');
});

test('patchSharedHistoryEntryWithRevision fills Blob attachment, respects active rows, and fails strictly on quota', async () => {
  const { idb, db } = makeDb();
  const policy = { mode: 'entries', entries: 20 };
  const sharedUuid = '00000000-0000-4000-8000-0000000000bb';

  await upsertSharedRunHistory(db, {
    id: 0,
    uuid: sharedUuid,
    name: 'Active original',
    json_body: '{"live":true}',
    request: { method: 'GET', url: 'https://api.example/live', last_run_at: 1000 },
  }, 'win-a', policy, 1000);

  const closed = await closeSharedHistoryTab(db, {
    id: 0,
    uuid: sharedUuid,
    name: 'Pending upload',
    json_body: '',
    closed_at: 2000,
    request: { method: 'POST', url: 'https://api.example/upload', body_format: 'binary' },
  }, 'win-b', policy);
  assert.notEqual(closed.entryId, sharedUuid);

  const firstAttachment = {
    name: 'first.bin',
    type: 'application/octet-stream',
    last_modified: 1000,
    blob: new Blob([new Uint8Array([1, 2])], { type: 'application/octet-stream' }),
    blob_id: 'b-1',
  };
  const skippedActive = await patchSharedHistoryEntryWithRevision(db, sharedUuid, { json_body: '{"hijack":true}' });
  assert.equal(skippedActive.patched, false);

  const patched = await patchSharedHistoryEntryWithRevision(db, closed.entryId, { json_body: '{"ready":true}', attachment: firstAttachment });
  assert.equal(patched.patched, true);
  const stored = await readSharedHistory(db);
  assert.equal(stored.find(e => e.uuid === sharedUuid).json_body, '{"live":true}');
  const patchedRow = stored.find(e => e.uuid === closed.entryId);
  assert.equal(patchedRow.json_body, '{"ready":true}');
  assert.equal(patchedRow.attachment.blob instanceof Blob, true);

  const secondAttachment = { name: 'second.bin', type: 'application/octet-stream', last_modified: 2000, blob: new Blob([new Uint8Array([3, 4])]) };
  assert.equal((await patchSharedHistoryEntryWithRevision(db, closed.entryId, { attachment: secondAttachment })).patched, false);
  assert.equal((await readSharedHistory(db)).find(e => e.uuid === closed.entryId).attachment.name, 'first.bin');

  idb.setQuota(10);
  await assert.rejects(
    patchSharedHistoryEntryWithRevision(db, closed.entryId, { json_body: '{"updated":true}' }),
    error => error.name === 'QuotaExceededError',
  );
  idb.setQuota(Infinity);
  assert.equal((await readSharedHistory(db)).find(e => e.uuid === closed.entryId).json_body, '{"ready":true}');
});

test('reconcileRestoredTabUuids and history writes avoid active cross-window uuid collisions', async () => {
  const sharedUuid = '00000000-0000-4000-8000-0000000000cc';
  const { db } = makeDb();
  const policy = { mode: 'entries', entries: 20 };

  await upsertSharedRunHistory(db, {
    id: 0,
    uuid: sharedUuid,
    name: 'Window A',
    request: { method: 'GET', url: 'https://api.example/live', last_run_at: 1000 },
  }, 'win-a', policy, 1000);

  const duplicatedTabs = reconcileRestoredTabUuids(
    [{ id: 0, uuid: sharedUuid }, { id: 1, uuid: sharedUuid }],
    await readSharedHistory(db),
    'win-a',
  );
  assert.notEqual(duplicatedTabs[0].uuid, sharedUuid);
  assert.notEqual(duplicatedTabs[1].uuid, sharedUuid);
  assert.notEqual(duplicatedTabs[0].uuid, duplicatedTabs[1].uuid);

  await upsertSharedRunHistory(db, {
    id: 2,
    uuid: sharedUuid,
    name: 'Window B run',
    request: { method: 'POST', url: 'https://api.example/dup', last_run_at: 2000 },
  }, 'win-b', policy, 2000);
  await closeSharedHistoryTab(db, {
    id: 3,
    uuid: sharedUuid,
    name: 'Window C close',
    closed_at: 2500,
    request: { method: 'GET', url: 'https://api.example/close' },
  }, 'win-c', policy);

  const visible = visibleSharedHistory(await readSharedHistory(db), 'win-third', new Set());
  assert.equal(visible.length, 3);
  assert.equal(new Set(visible.map(historyEntryId)).size, 3);

  await releaseWindowHistory(db, 'win-a');
  const reloadedTabs = reconcileRestoredTabUuids([{ id: 0 }], await readSharedHistory(db), 'win-a');
  assert.equal(reloadedTabs[0].uuid, sharedUuid);
});

test('pruneSharedHistory and pruneClosedTabs accept explicit now clock for day retention', async () => {
  const { db } = makeDb();
  const policy = { mode: 'days', days: 1 };
  const baseNow = 100 * day;
  const boundaryEntry = {
    id: 0,
    uuid: '00000000-0000-4000-8000-0000000000dd',
    history_id: '00000000-0000-4000-8000-0000000000dd',
    closed_at: baseNow - day + 1,
    request: { method: 'GET', url: 'https://api.example/boundary' },
  };
  await seedHistory(db, [boundaryEntry]);
  assert.equal(pruneClosedTabs([boundaryEntry], policy, baseNow).length, 1);
  assert.equal((await pruneSharedHistory(db, policy, baseNow)).retained.length, 1);
  assert.equal((await pruneSharedHistory(db, policy, baseNow + day)).retained.length, 0);
  assert.equal((await readSharedHistory(db)).length, 0);
});

test('active-window tracking detects never-run duplicated browser tabs while reload preserves uuids', async () => {
  const { idb, db } = makeDb();
  const policy = { mode: 'entries', entries: 20 };
  const draftUuid = '00000000-0000-4000-8000-0000000000ff';

  await markWindowActive(db, 'win-a', 1000);
  assert.equal(await isWindowActive(db, 'win-a', 2000), true);
  assert.equal(await isWindowActive(db, 'win-a', 1000 + 8 * day), false);

  const duplicated = reconcileRestoredTabUuids(
    [{ id: 0, uuid: draftUuid }],
    [],
    'win-a',
    await isWindowActive(db, 'win-a', 2000),
  );
  assert.notEqual(duplicated[0].uuid, draftUuid);

  await markWindowInactive(db, 'win-a');
  assert.equal(await isWindowActive(db, 'win-a', 5000), false);
  const reloaded = reconcileRestoredTabUuids(
    [{ id: 0, uuid: draftUuid }],
    [],
    'win-a',
    await isWindowActive(db, 'win-a', 5000),
  );
  assert.equal(reloaded[0].uuid, draftUuid);

  // Stale expired window records are pruned when another window refreshes.
  await markWindowActive(db, 'win-stale', 1000);
  await markWindowActive(db, 'win-fresh', 1000 + 8 * day);
  assert.equal(await isWindowActive(db, 'win-stale', 1000 + 8 * day), false);
  assert.equal(await isWindowActive(db, 'win-fresh', 1000 + 8 * day), true);
  const ids = await readActiveWindowIds(db, 1000 + 8 * day);
  assert.deepEqual(Array.from(ids), ['win-fresh']);
  assert.equal(idb.getStoreSnapshot(DB_NAME, 'meta').some(r => r.key.endsWith('win-stale')), false);

  // Periodic refresh keeps long-lived windows active past base TTL.
  const t0 = 1_000_000;
  await markWindowActive(db, 'win-long', t0);
  await markWindowActive(db, 'win-long', t0 + ACTIVE_WINDOW_TTL_MS - ACTIVE_WINDOW_REFRESH_MS);
  assert.equal(await isWindowActive(db, 'win-long', t0 + 10 * day), true);
});

test('transferOrRemoveRestoredHistory skips entries replaced concurrently, handles quota strictly, and bumps revisions', async () => {
  const { idb, db } = makeDb();
  const policy = { mode: 'entries', entries: 20 };
  const uuid = '00000000-0000-4000-8000-0000000000ac';

  const original = {
    id: 0,
    uuid,
    history_id: uuid,
    json_body: '{"old":true}',
    closed_at: 1000,
    request: { method: 'GET', url: 'https://api.example/old', last_run_at: 1000 },
  };
  const replacement = {
    id: 0,
    uuid,
    history_id: uuid,
    json_body: '{"replacement":true}',
    closed_at: 2000,
    request: { method: 'GET', url: 'https://api.example/new' },
  };
  await seedHistory(db, [replacement]);

  const staleRunResult = await transferOrRemoveRestoredHistory(db, uuid, { tabId: 1, windowId: 'win-a', hasBeenRun: true, expectedEntryJson: JSON.stringify(original) });
  assert.equal(staleRunResult.matched, false);
  assert.equal((await readSharedHistory(db))[0].json_body, '{"replacement":true}');

  const currentRow = (await readSharedHistory(db))[0];
  idb.setQuota(10);
  await assert.rejects(
    transferOrRemoveRestoredHistory(db, uuid, { tabId: 1, windowId: 'win-a-long', hasBeenRun: true, expectedEntryJson: JSON.stringify(currentRow), expectedRevision: currentRow.revision }),
    error => error.name === 'QuotaExceededError',
  );
  idb.setQuota(Infinity);

  const matchedResult = await transferOrRemoveRestoredHistory(db, uuid, { tabId: 2, windowId: 'win-a', hasBeenRun: false, expectedEntryJson: JSON.stringify(currentRow), expectedRevision: currentRow.revision });
  assert.equal(matchedResult.matched, true);
  assert.equal((await readSharedHistory(db)).length, 0);
  assert.equal(pickUnusedTabId({ active_tab: 0, next_tab_id: 4, tabs: [{ id: 0 }, { id: 2 }] }), 4);
});

test('history writes stamp distinct revisions, reject byte-identical reimports, and serialize concurrent IndexedDB transactions', async () => {
  const { db } = makeDb();
  const policy = { mode: 'entries', entries: 20 };
  const uuid = '00000000-0000-4000-8000-0000000000ad';
  const baseRequest = {
    created_at: { epoch_ms: 1000, utc_offset_minutes: 0 },
    last_run_at: { epoch_ms: 2000, utc_offset_minutes: 0 },
    method: 'POST',
    url: 'https://api.example/same',
    params: [],
    headers: { rows: [], dismissed: [] },
    cookies: [],
    body_format: 'json',
    timeout_seconds: 15,
    timeout_inherited: false,
    follow_redirects: true,
    follow_redirects_inherited: true,
    convert_json_on_send: false,
    minimize_json_on_send: false,
    tags: [],
    url_encoded: '',
    url_encoded_rows: [],
    multipart: '',
    multipart_rows: [],
    text: '',
    selected_panel: 'body',
  };

  await closeSharedHistoryTab(db, {
    id: 0,
    uuid,
    name: 'Identical payload',
    color: 0,
    closed_at: 3000,
    request: baseRequest,
    json_body: '{"same":true}',
  }, 'win-a', policy);
  const initialRow = (await readSharedHistory(db))[0];
  const initialExpectedJson = JSON.stringify(initialRow);

  const parsed = parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    history: [{ uuid, id: 0, name: 'Identical payload', color: 0, closed_at: 3000, request: baseRequest, json_body: '{"same":true}' }],
  }), 4000);
  await commitImportToDatabase(db, { parsed, mode: 'replace', retention: policy, windowId: 'win-b', now: 4000 });
  const replacementRow = (await readSharedHistory(db))[0];
  assert.notEqual(replacementRow.revision, initialRow.revision);

  const staleAttempt = await transferOrRemoveRestoredHistory(db, uuid, { tabId: 1, windowId: 'win-b', hasBeenRun: true, expectedEntryJson: initialExpectedJson, expectedRevision: initialRow.revision });
  assert.equal(staleAttempt.matched, false);

  // Concurrent import + upsertSharedRunHistory both preserve their rows via IDB transactions.
  const secondParsed = parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    history: [{ uuid: '00000000-0000-4000-8000-0000000000d1', id: 0, color: 0, closed_at: 5000, request: baseRequest, json_body: '{}' }],
  }), 5000);
  await Promise.all([
    commitImportToDatabase(db, { parsed: secondParsed, mode: 'add', retention: policy, windowId: 'win-a', now: 5000 }),
    upsertSharedRunHistory(db, {
      id: 4,
      uuid: '00000000-0000-4000-8000-0000000000d2',
      request: baseRequest,
      json_body: '{"live":true}',
    }, 'win-a', policy, 5000),
  ]);
  const ids = (await readSharedHistory(db)).map(r => r.uuid).sort();
  assert.deepEqual(ids, [
    uuid,
    '00000000-0000-4000-8000-0000000000d1',
    '00000000-0000-4000-8000-0000000000d2',
  ]);
});

test('removeSharedHistory, close transitions, and intervening archive unlinks track exact revisions', async () => {
  const { db } = makeDb();
  const policy = { mode: 'entries', entries: 20 };
  const uuid = '00000000-0000-4000-8000-0000000000e1';
  const closeToken = 'close-tok-archive';
  const toRevision = 'close-patched-after-unlink';

  const stored = await closeSharedHistoryTab(db, {
    id: 0,
    uuid,
    history_id: uuid,
    archive_id: 'arch-1',
    close_token: closeToken,
    closed_at: 1000,
    request: { method: 'GET', url: 'https://api.example/linked' },
    json_body: '',
  }, 'win-a', policy);

  await db.runTransaction([STORE_ARCHIVE], 'readwrite', stores => stores.archive.put({ id: 'arch-1', request: {} }));
  await removeArchivedRequest(db, 'arch-1');
  const intermediateRev = (await readSharedHistory(db))[0].revision;
  assert.notEqual(intermediateRev, stored.revision);

  const patched = await patchSharedHistoryEntryWithRevision(db, uuid, { json_body: '{"restored":true}' }, closeToken, toRevision);
  assert.deepEqual(patched, { patched: true, fromRevision: intermediateRev, toRevision });

  assert.equal((await removeSharedHistory(db, uuid, stored.revision)).matched, false);
  assert.equal((await removeSharedHistory(db, uuid, '')).matched, false);
  assert.equal((await removeSharedHistory(db, uuid, toRevision)).matched, true);
  assert.equal((await readSharedHistory(db)).length, 0);
});

test('reconcileLiveTabUuids updates displaced open-tab UUIDs for live sent tabs without colliding with closed rows', async () => {
  const { db } = makeDb();
  const policy = { mode: 'entries', entries: 20 };
  const inactiveUuid = '00000000-0000-4000-8000-0000000000b1';
  const sampleReq = { method: 'POST', url: 'https://api.example/reopened', body_format: 'json', headers: { rows: [] }, last_run_at: 2000 };

  await seedHistory(db, [{
    id: 0,
    uuid: inactiveUuid,
    history_id: inactiveUuid,
    name: 'B closed copy',
    color: 0,
    closed_at: 2000,
    request: sampleReq,
    json_body: '{"from":"B"}',
  }]);

  const resumedOpenInA = [{ id: 0, uuid: inactiveUuid, name: 'A open copy', color: 0, request: sampleReq, json_body: '{"from":"A"}' }];
  const remint = reconcileLiveTabUuids(resumedOpenInA, await readSharedHistory(db), 'win-a');
  assert.equal(remint.length, 1);
  assert.notEqual(resumedOpenInA[0].uuid, inactiveUuid);
});

test('inactive window recovery, recoverPendingCloseTab, and clearOrphanedCloseTokens heal interrupted closes reliably', async () => {
  const { db } = makeDb();
  const policy = { mode: 'entries', entries: 20 };
  const uuidProvisional = '00000000-0000-4000-8000-000000000101';
  const uuidUnwritten = '00000000-0000-4000-8000-000000000102';
  const uuidOrphan = '00000000-0000-4000-8000-000000000103';

  await closeSharedHistoryTab(db, {
    id: 0,
    uuid: uuidProvisional,
    history_id: uuidProvisional,
    close_token: 'close-tok-heal',
    closed_at: 1000,
    request: { method: 'POST', url: 'https://api.example/provisional', headers: { rows: [] }, body_format: 'json' },
    json_body: '{"draft":1}',
  }, 'win-a', policy);
  const healed = await recoverPendingCloseTab(db, {
    id: 0,
    uuid: uuidProvisional,
    history_id: uuidProvisional,
    close_token: 'close-tok-heal',
    provisional_committed: true,
    closed_at: 1000,
    request: { method: 'POST', url: 'https://api.example/provisional', headers: { rows: [] }, body_format: 'json' },
    json_body: '{"draft":1}',
  }, 'win-a', policy);
  assert.equal(healed.recoveredExisting, true);
  assert.equal((await readSharedHistory(db))[0].incomplete_close, true);

  const recUnwritten = await recoverPendingCloseTab(db, {
    id: 1,
    uuid: uuidUnwritten,
    history_id: uuidUnwritten,
    close_token: 'tok-unwritten',
    provisional_committed: false,
    closed_at: 1100,
    request: { method: 'PUT', url: 'https://api.example/unwritten' },
    json_body: '{"saved":true}',
  }, 'win-a', policy);
  assert.equal(recUnwritten.recoveredExisting, false);

  await markWindowActive(db, 'win-dead', 1000);
  await closeSharedHistoryTab(db, {
    id: 2,
    uuid: uuidOrphan,
    history_id: uuidOrphan,
    close_token: 'tok-orphan',
    closed_at: 1200,
    request: { method: 'POST', url: 'https://api.example/orphan', headers: { rows: [] }, body_format: 'binary' },
    json_body: '',
  }, 'win-dead', policy);

  // While win-dead is active, clearOrphanedCloseTokens preserves tok-orphan.
  assert.deepEqual((await clearOrphanedCloseTokens(db, 1500)).healed, []);
  await markWindowInactive(db, 'win-dead');
  const cleared = await clearOrphanedCloseTokens(db, 2000);
  assert.equal(cleared.healed.length, 1);
  assert.equal(cleared.healed[0].id, uuidOrphan);
  const orphanRow = (await readSharedHistory(db)).find(item => item.uuid === uuidOrphan);
  assert.equal(orphanRow.incomplete_close, true);
  assert.equal(findAffectedCloseFailure([orphanRow]), RECOVERED_INCOMPLETE_HISTORY_ERROR);
});

test('markSharedHistoryCloseFailed and incomplete_parts persist per-part incomplete state across reopen and export', async () => {
  const { db } = makeDb();
  const policy = { mode: 'entries', entries: 20 };
  const uuidFailed = '00000000-0000-4000-8000-000000000161';
  const uuidMixed = '00000000-0000-4000-8000-000000000171';

  await closeSharedHistoryTab(db, {
    id: 0,
    name: 'Upload Report',
    uuid: uuidFailed,
    history_id: uuidFailed,
    close_token: 'tok-cross-fail',
    closed_at: 1000,
    json_body: '',
    request: { method: 'POST', url: 'https://api.example/upload', body_format: 'binary', headers: { rows: [] }, last_run_at: 1000 },
  }, 'win-a', policy);
  const failed = await markSharedHistoryCloseFailed(db, uuidFailed, 'tok-cross-fail');
  assert.equal(failed.marked, true);
  const failedRow = (await readSharedHistory(db)).find(e => e.uuid === uuidFailed);
  assert.equal(failedRow.incomplete_close, true);
  assert.equal(findAffectedCloseFailure([failedRow]), RECOVERED_INCOMPLETE_HISTORY_ERROR);

  // Mixed incomplete_parts ['json', 'binary']: patching JSON while keeping binary incomplete preserves binary guard only.
  await closeSharedHistoryTab(db, {
    id: 1,
    uuid: uuidMixed,
    history_id: uuidMixed,
    close_token: 'tok-mixed',
    incomplete_parts: ['json', 'binary'],
    closed_at: 2000,
    json_body: '',
    request: { method: 'POST', url: 'https://api.example/mixed', body_format: 'json', headers: { rows: [] }, last_run_at: 2000 },
  }, 'win-a', policy);
  await patchSharedHistoryEntryWithRevision(db, uuidMixed, { json_body: '{"ok":true}' }, 'tok-mixed', null, ['binary']);
  const mixedRow = (await readSharedHistory(db)).find(e => e.uuid === uuidMixed);
  assert.equal(mixedRow.incomplete_close, undefined);
  assert.deepEqual(mixedRow.incomplete_parts, ['binary']);
  assert.equal(isActiveFormatIncomplete(mixedRow), false);

  // Switching to JSON exports cleanly and strips internal incomplete_parts.
  const exported = await exportEntriesToPayload({
    includeHistory: true,
    includeArchive: false,
    storedHistory: [mixedRow],
    now: 3000,
  });
  assert.equal(exported.history.length, 1);
  assert.equal(exported.history[0].incomplete_parts, undefined);

  // Reopening preserves incomplete binary state when switched back to Binary.
  const reopenedParts = inferIncompleteParts(mixedRow);
  assert.deepEqual(reopenedParts, { json: false, binary: true });
  const tracker = createIncompleteBodyTracker();
  tracker.markIncomplete(reopenedParts);
  const docs = {
    hasRestoredIncompleteBody: format => tracker.isIncomplete(format),
    hasPendingRequestRead: () => false,
    hasBinaryFile: () => false,
    ensureJsonBody: async body => body,
    readJsonBody: async () => '{"ok":true}',
    ensureAttachment: async () => undefined,
  };
  const searchBinary = await resolveSearchTabSnapshot({
    id: 1,
    uuid: uuidMixed,
    json_body: '{"ok":true}',
    request: { method: 'POST', url: 'https://api.example/mixed', body_format: 'binary', headers: { rows: [] } },
  }, docs);
  assert.equal(searchBinary.incomplete_body, true);
  await assert.rejects(
    resolveArchiveBody({ body_format: 'binary' }, '', docs),
    /has not finished saving its body or attachment/,
  );

  // Repairing attachment in active row clears incomplete state.
  const repairedBlob = new Blob([new Uint8Array([1, 2, 3])], { type: 'application/octet-stream' });
  await transferOrRemoveRestoredHistory(db, uuidFailed, { tabId: 4, windowId: 'win-b', hasBeenRun: true, expectedEntryJson: JSON.stringify(failedRow), expectedRevision: failedRow.revision });
  await syncSharedRunHistory(db, [{
    id: 4,
    uuid: uuidFailed,
    json_body: '',
    attachment: { name: 'repaired.bin', type: 'application/octet-stream', last_modified: 2000, blob: repairedBlob, blob_id: 'rep-1' },
    request: { method: 'POST', url: 'https://api.example/upload', body_format: 'binary', headers: { rows: [] }, last_run_at: 2000 },
  }], 'win-b', policy);
  const repaired = (await readSharedHistory(db)).find(e => e.uuid === uuidFailed);
  assert.equal(findAffectedCloseFailure([repaired]), null);
});

test('closeSharedHistoryTab fails strictly on quota without wiping history', async () => {
  const { idb, db } = makeDb();
  const existingUuid = '00000000-0000-4000-8000-000000000241';
  const policy = { mode: 'entries', entries: 20 };

  await closeSharedHistoryTab(db, {
    id: 0,
    uuid: existingUuid,
    history_id: existingUuid,
    closed_at: 1000,
    json_body: `{"old":"${'x'.repeat(400)}"}`,
    request: { method: 'GET', url: 'https://api.example/old', body_format: 'json', headers: { rows: [] } },
  }, 'win-a', policy);

  idb.setQuota(20);
  await assert.rejects(
    closeSharedHistoryTab(db, {
      id: 1,
      uuid: '00000000-0000-4000-8000-000000000243',
      close_token: 'tok-tiny',
      incomplete_parts: ['binary'],
      closed_at: 3000,
      json_body: `{"stale":"${'s'.repeat(1000)}"}`,
      request: { method: 'POST', url: 'https://api.example/tiny', body_format: 'binary', headers: { rows: [] } },
    }, 'win-a', policy),
    error => error.name === 'QuotaExceededError',
  );
  assert.deepEqual(idb.getStoreSnapshot(DB_NAME, STORE_HISTORY).map(historyEntryId), [existingUuid]);
});

test('pruneSharedHistory prunes atomically without deleting concurrent saves from another window', async () => {
  const { db } = makeDb();
  const basePolicy = { mode: 'entries', entries: 10 };
  const olderUuid = '00000000-0000-4000-8000-000000000301';
  const newerUuid = '00000000-0000-4000-8000-000000000302';
  const concurrentUuid = '00000000-0000-4000-8000-000000000303';

  await closeSharedHistoryTab(db, {
    id: 0,
    uuid: olderUuid,
    history_id: olderUuid,
    closed_at: 1000,
    json_body: '{"old":true}',
    request: { method: 'GET', url: 'https://api.example/1', body_format: 'json', headers: { rows: [] } },
  }, 'win-a', basePolicy, 1000);
  await closeSharedHistoryTab(db, {
    id: 1,
    uuid: newerUuid,
    history_id: newerUuid,
    closed_at: 2000,
    json_body: '{"new":true}',
    request: { method: 'GET', url: 'https://api.example/2', body_format: 'json', headers: { rows: [] } },
  }, 'win-a', basePolicy, 2000);

  // Interleave pruneSharedHistory (entries: 2) with a concurrent save from win-b.
  const [pruned] = await Promise.all([
    pruneSharedHistory(db, { mode: 'entries', entries: 2 }, 3000),
    closeSharedHistoryTab(db, {
      id: 0,
      uuid: concurrentUuid,
      history_id: concurrentUuid,
      closed_at: 3000,
      json_body: '{"concurrent":true}',
      request: { method: 'GET', url: 'https://api.example/3', body_format: 'json', headers: { rows: [] } },
    }, 'win-b', basePolicy, 3000),
  ]);
  const storedIds = (await readSharedHistory(db)).map(e => e.uuid);
  assert.ok(storedIds.includes(concurrentUuid));
  assert.ok(pruned.retained.length <= 2);
});

test('upsertSharedRunHistory and closeSharedHistoryTab fail strictly on quota without evicting rows', async () => {
  const { idb, db } = makeDb();
  const policy = { mode: 'entries', entries: 20 };
  const liveOtherUuid = '00000000-0000-4000-8000-000000000311';
  const closedOldUuid = '00000000-0000-4000-8000-000000000312';
  const sendTargetUuid = '00000000-0000-4000-8000-000000000313';
  const closeTargetUuid = '00000000-0000-4000-8000-000000000314';

  await upsertSharedRunHistory(db, {
    id: 0,
    uuid: liveOtherUuid,
    json_body: `{"other":"${'a'.repeat(300)}"}`,
    request: { method: 'POST', url: 'https://api.example/other', body_format: 'json', headers: { rows: [] }, last_run_at: 1000 },
  }, 'win-other', policy, 1000);
  await closeSharedHistoryTab(db, {
    id: 1,
    uuid: closedOldUuid,
    history_id: closedOldUuid,
    closed_at: 1500,
    json_body: `{"closed":"${'b'.repeat(400)}"}`,
    request: { method: 'POST', url: 'https://api.example/closed', body_format: 'json', headers: { rows: [] }, last_run_at: 1500 },
  }, 'win-a', policy, 1500);

  const bytesBeforeSend = idb.getTotalBytes(DB_NAME);
  idb.setQuota(bytesBeforeSend + 150);

  // Sending a request with a large Blob fails strictly with QuotaExceededError without evicting older closed rows or win-other.
  await assert.rejects(
    upsertSharedRunHistory(db, {
      id: 2,
      uuid: sendTargetUuid,
      attachment: {
        name: 'big.bin',
        type: 'application/octet-stream',
        last_modified: 2000,
        blob: new Blob([new Uint8Array(600)], { type: 'application/octet-stream' }),
        blob_id: 'send-blob',
      },
      request: { method: 'POST', url: 'https://api.example/send', body_format: 'binary', headers: { rows: [] }, last_run_at: 2000 },
    }, 'win-a', policy, 2000),
    error => error.name === 'QuotaExceededError',
  );
  const afterFailedSend = (await readSharedHistory(db)).map(e => e.uuid);
  assert.deepEqual(afterFailedSend.sort(), [liveOtherUuid, closedOldUuid].sort());

  idb.setQuota(bytesBeforeSend);
  await assert.rejects(closeSharedHistoryTab(db, {
    id: 3,
    uuid: closeTargetUuid,
    history_id: closeTargetUuid,
    closed_at: 3000,
    json_body: '{"compact":true}',
    request: { method: 'POST', url: 'https://api.example/close', body_format: 'json', headers: { rows: [] }, last_run_at: 3000 },
  }, 'win-a', policy, 3000), error => error.name === 'QuotaExceededError');
  assert.deepEqual((await readSharedHistory(db)).map(e => e.uuid).sort(), [liveOtherUuid, closedOldUuid].sort());
});

test('reclaimWindowHistory and deleteOpenTabsSnapshotIfInactive guard against active window heartbeats inside IDB transactions', async () => {
  const { db } = makeDb();
  const policy = { mode: 'entries', entries: 20 };
  const now = 50_000;

  await markWindowActive(db, 'win-prev', now);
  await upsertSharedRunHistory(db, {
    id: 0,
    uuid: '00000000-0000-4000-8000-000000000321',
    json_body: '{}',
    request: { method: 'GET', url: 'https://api.example/prev', last_run_at: now },
  }, 'win-prev', policy, now);
  await writeOpenTabsSnapshot(db, 'win-prev', { active_tab: 0, tabs: [{ id: 0, name: 'Prev tab' }] }, [], now);

  // While win-prev has a fresh heartbeat, another window must not reclaim its history or delete its open_tabs snapshot.
  const skippedReclaim = await reclaimWindowHistory(db, 'win-prev', 'win-new', new Set([0]), true, now + 100);
  assert.equal(skippedReclaim.changed, false);
  assert.equal(skippedReclaim.skippedActiveWindow, true);
  assert.equal((await readSharedHistory(db))[0].owner_window_id, 'win-prev');

  const deletedWhileActive = await deleteOpenTabsSnapshotIfInactive(db, 'win-prev', now + 100);
  assert.equal(deletedWhileActive, false);
  assert.ok(await readOpenTabsSnapshot(db, 'win-prev'));

  // Reclaiming our own window on pageshow still runs even while our own heartbeat is active.
  const selfReclaim = await reclaimWindowHistory(db, 'win-prev', 'win-prev', new Set([0]), true, now + 100);
  assert.equal(selfReclaim.skippedActiveWindow, undefined);

  // Once win-prev becomes inactive, reclaim and snapshot cleanup succeed atomically.
  await markWindowInactive(db, 'win-prev');
  const reclaimed = await reclaimWindowHistory(db, 'win-prev', 'win-new', new Set([0]), true, now + 200);
  assert.equal(reclaimed.changed, true);
  assert.equal((await readSharedHistory(db))[0].owner_window_id, 'win-new');

  const deletedAfterInactive = await deleteOpenTabsSnapshotIfInactive(db, 'win-prev', now + 200);
  assert.equal(deletedAfterInactive, true);
  assert.equal(await readOpenTabsSnapshot(db, 'win-prev'), undefined);
});

test('clearSharedHistory deletes closed entries while preserving tabs open in any live window', async () => {
  const { db } = makeDb();
  const policy = { mode: 'entries', entries: 20 };
  const ownOpenId = '00000000-0000-4000-8000-000000000401';
  const ownUuidOnlyId = '00000000-0000-4000-8000-000000000402';
  const closedOwnId = '00000000-0000-4000-8000-000000000403';
  const otherWinActiveId = '00000000-0000-4000-8000-000000000404';
  const closedOldId = '00000000-0000-4000-8000-000000000405';

  await upsertSharedRunHistory(db, {
    id: 1,
    uuid: ownOpenId,
    request: { method: 'GET', url: 'https://api.example/open', headers: { rows: [] }, last_run_at: 1000 },
  }, 'win-self', policy, 1000);
  await closeSharedHistoryTab(db, {
    id: 2,
    uuid: ownUuidOnlyId,
    history_id: ownUuidOnlyId,
    closed_at: 1500,
    request: { method: 'GET', url: 'https://api.example/open-uuid', headers: { rows: [] }, last_run_at: 1500 },
  }, 'win-self', policy, 1500);
  await closeSharedHistoryTab(db, {
    id: 3,
    uuid: closedOwnId,
    history_id: closedOwnId,
    closed_at: 2000,
    request: { method: 'POST', url: 'https://api.example/closed-self', headers: { rows: [] }, last_run_at: 2000 },
  }, 'win-self', policy, 2000);
  await upsertSharedRunHistory(db, {
    id: 4,
    uuid: otherWinActiveId,
    request: { method: 'GET', url: 'https://api.example/other', headers: { rows: [] }, last_run_at: 2500 },
  }, 'win-other', policy, 2500);
  await seedHistory(db, [{
    id: 5,
    uuid: closedOldId,
    history_id: closedOldId,
    closed_at: 500,
    request: { method: 'DELETE', url: 'https://api.example/closed-old', headers: { rows: [] }, last_run_at: 500 },
  }]);

  const liveWinOpenId = '00000000-0000-4000-8000-000000000406';
  const liveWinClosedId = '00000000-0000-4000-8000-000000000407';
  await markWindowActive(db, 'win-live', 3000);
  await upsertSharedRunHistory(db, {
    id: 6,
    uuid: liveWinOpenId,
    request: { method: 'GET', url: 'https://api.example/live', headers: { rows: [] }, last_run_at: 2600 },
  }, 'win-live', policy, 2600);
  await closeSharedHistoryTab(db, {
    id: 7,
    uuid: liveWinClosedId,
    history_id: liveWinClosedId,
    closed_at: 2700,
    request: { method: 'GET', url: 'https://api.example/live-closed', headers: { rows: [] }, last_run_at: 2700 },
  }, 'win-live', policy, 2700);

  // win-other has no heartbeat, so its "open" row belongs to a window that is gone.
  const cleared = await clearSharedHistory(db, 'win-self', new Set([1]), new Set([ownUuidOnlyId]), 3000);
  const kept = [ownOpenId, ownUuidOnlyId, liveWinOpenId].sort();
  assert.deepEqual(cleared.retained.map(entry => historyEntryId(entry)).sort(), kept);
  assert.deepEqual(cleared.removedIds.sort(), [closedOwnId, otherWinActiveId, closedOldId, liveWinClosedId].sort());

  const remaining = await readSharedHistory(db);
  assert.deepEqual(remaining.map(entry => historyEntryId(entry)).sort(), kept);
});

// Web Locks where only `heldIds` windows hold their lock; requests for a held lock wait for abort.
function fakeWindowLocks(heldIds) {
  const held = new Set(heldIds.map(windowLockName));
  return {
    query: async () => ({ held: [...held, 'unrelated-lock'].map(name => ({ name })), pending: [] }),
    request: (name, options, callback) => (held.has(name)
      ? new Promise((_, reject) => options.signal.addEventListener('abort', () => reject(options.signal.reason)))
      : Promise.resolve().then(callback)),
  };
}

test('with Web Locks, a crashed window with a fresh heartbeat is no longer treated as open', async () => {
  const { db } = makeDb();
  const now = 1000;
  const policy = { mode: 'entries', entries: 20 };
  const closingId = '00000000-0000-4000-8000-000000000701';
  const crashedOpenId = '00000000-0000-4000-8000-000000000702';
  await markWindowActive(db, 'win-crashed', now);
  await markWindowActive(db, 'win-live', now);
  // win-crashed died while closing one tab, with another tab still open.
  await closeSharedHistoryTab(db, {
    id: 1,
    uuid: closingId,
    history_id: closingId,
    close_token: 'tok-crashed',
    closed_at: now,
    request: { method: 'GET', url: 'https://api.example/closing', headers: { rows: [] }, body_format: 'json' },
    json_body: '',
  }, 'win-crashed', policy, now);
  await upsertSharedRunHistory(db, {
    id: 2,
    uuid: crashedOpenId,
    request: { method: 'GET', url: 'https://api.example/open', headers: { rows: [] }, last_run_at: now },
  }, 'win-crashed', policy, now);

  setWindowLocks(fakeWindowLocks(['win-live']));
  try {
    assert.equal(await isWindowActive(db, 'win-crashed', now), false);
    assert.equal(await isWindowActive(db, 'win-live', now), true);
    assert.deepEqual([...await readActiveWindowIds(db, now)], ['win-live']);
    assert.equal(await isWindowLockHeld('win-crashed'), false);
    assert.equal(await isWindowLockHeld('win-live', 10), true);
    // The interrupted close heals right away instead of blocking reopen and export for days.
    assert.deepEqual((await clearOrphanedCloseTokens(db, now)).healed.map(item => item.id), [closingId]);
    // Clearing history drops the crashed window's "open" row.
    const cleared = await clearSharedHistory(db, 'win-live', new Set(), null, now);
    assert.deepEqual(cleared.retained, []);
  } finally {
    setWindowLocks(null);
  }
  // Without Web Locks, the heartbeat still decides.
  assert.equal(await isWindowActive(db, 'win-crashed', now), true);
  assert.equal(await isWindowLockHeld('win-crashed'), null);
});
