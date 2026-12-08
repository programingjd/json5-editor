import assert from 'node:assert/strict';
import test from 'node:test';
import {
  EXPORT_FORMAT,
  EXPORT_VERSION,
  INCOMPLETE_BODY_HISTORY_ERROR,
  INCOMPLETE_HISTORY_ERROR,
  RECOVERED_INCOMPLETE_HISTORY_ERROR,
  TRANSFER_BUSY_ERROR,
  TRANSFER_LOCK_EXPORT_NAME,
  TRANSFER_LOCK_IMPORT_NAME,
  TRANSFER_LOCK_NAME,
  applyImportData,
  buildExportPayload,
  classifyHistoryReopen,
  commitImportToDatabase,
  commitPendingClosePatchWithQuotaFallback,
  computeCollectionFingerprints,
  computeImportPreview,
  computeReplacePreviewCounts,
  createIncompleteBodyTracker,
  createPendingImportController,
  createTransferLockCoordinator,
  ensurePendingJsonBody,
  ensurePendingJsonBodySnapshot,
  exportEntriesToPayload,
  exportFileName,
  findAffectedCloseFailure,
  parseImportPayload,
  prepareClosedHistoryForSearch,
  prepareImportForStorage,
  resolveArchiveBody,
  resolvePendingClosePatch,
  resolveSearchTabSnapshot,
  selectSearchSnapshotForExport,
  selectSearchSnapshotItem,
} from './request-transfer.js';
import { DB_NAME, STORE_ARCHIVE, STORE_HISTORY, createRequestDatabase } from './request-db.js';
import { createMemoryIndexedDB } from './test-idb.js';
import { archiveRequest, readArchive } from './request-archive.js';
import {
  closeSharedHistoryTab,
  isWindowActive,
  markWindowActive,
  patchSharedHistoryEntryWithRevision,
  pruneClosedTabs,
  readActiveWindowIds,
  readSharedHistory,
  reconcileLiveTabUuids,
  upsertSharedRunHistory,
  visibleSharedHistory,
  writeSharedHistoryStrict,
} from './request-history.js';
import { searchRequests } from './request-search.js';

function makeDb(options = {}) {
  const idb = createMemoryIndexedDB(options);
  return { idb, db: createRequestDatabase({ idbFactory: idb }) };
}

function createMutex() {
  let tail = Promise.resolve();
  return fn => {
    const next = tail.then(fn, fn);
    tail = next.then(() => undefined, () => undefined);
    return next;
  };
}

const DAY_MS = 24 * 60 * 60 * 1000;
const UUID_OPEN_UNSAVED = '00000000-0000-4000-8000-000000000001';
const UUID_RUN = '00000000-0000-4000-8000-000000000002';
const UUID_CLOSED = '00000000-0000-4000-8000-000000000003';
const UUID_ARCH_1 = '00000000-0000-4000-8000-000000000004';
const UUID_BIN_TAB = '00000000-0000-4000-8000-000000000005';
const UUID_ARCH_BIN = '00000000-0000-4000-8000-000000000006';
const UUID_EXISTING_CLOSED = '00000000-0000-4000-8000-000000000007';
const UUID_EXISTING_ARCH = '00000000-0000-4000-8000-000000000008';
const UUID_NEW_HIST = '00000000-0000-4000-8000-000000000009';
const UUID_NEW_ARCH = '00000000-0000-4000-8000-00000000000a';
const UUID_KEPT_CLOSED = '00000000-0000-4000-8000-00000000000b';
const UUID_OLD_ARCH = '00000000-0000-4000-8000-00000000000c';
const UUID_FRESH_ARCH = '00000000-0000-4000-8000-00000000000d';
const UUID_KEPT_RETENTION = '00000000-0000-4000-8000-00000000000e';
const UUID_DROPPED_RETENTION = '00000000-0000-4000-8000-00000000000f';

function sampleSavedRequest(overrides = {}) {
  return {
    created_at: { epoch_ms: 1760000000000, utc_offset_minutes: 60 },
    method: 'POST',
    url: 'https://api.example.com/items',
    params: [{ key: 'page', value: '1', has_value: true, enabled: true }],
    headers: {
      rows: [{ name: 'Accept', value: 'application/json', default_index: null, inherited: false }],
      dismissed: [],
    },
    cookies: [],
    body_format: 'json',
    timeout_seconds: 15,
    timeout_inherited: false,
    follow_redirects: true,
    follow_redirects_inherited: true,
    convert_json_on_send: true,
    minimize_json_on_send: false,
    tags: [{ name: 'Auth', color: '#112233' }],
    url_encoded: '',
    url_encoded_rows: [],
    multipart: '',
    multipart_rows: [],
    text: '',
    selected_panel: 'body',
    ...overrides,
  };
}

function sampleArchivedRequest(overrides = {}) {
  return {
    method: 'GET',
    url: 'https://api.example.com/archived',
    headers: 'Accept: application/json',
    body_format: 'no_body',
    timeout_ms: 30_000,
    follow_redirects: true,
    name: 'Saved endpoint',
    tags: [{ name: 'Auth', color: '#112233' }],
    created_at: { epoch_ms: 1760000000000, utc_offset_minutes: 0 },
    body: '',
    ...overrides,
  };
}

test('exportFileName formats local calendar date', () => {
  const date = new Date(2026, 11, 6, 22, 15, 0);
  assert.equal(exportFileName('http-client-export', date), 'http-client-export-2026-12-06.json');
  assert.equal(exportFileName('http-client-search-export', date), 'http-client-search-export-2026-12-06.json');
});

test('buildExportPayload toggles sections, includes open unsaved tabs, deduplicates against run history, strips window fields, and syncs tag colors', () => {
  const now = 100 * DAY_MS;
  const openUnsaved = {
    id: 0,
    uuid: UUID_OPEN_UNSAVED,
    name: null,
    color: 0,
    request: sampleSavedRequest({ last_run_at: undefined, url: 'https://draft.example' }),
    json_body: '{"draft":true}',
  };
  const openRun = {
    id: 1,
    uuid: UUID_RUN,
    name: 'Live copy',
    color: 1,
    archive_id: UUID_ARCH_1,
    request: sampleSavedRequest({ url: 'https://live.example' }),
    json_body: '{"live":2}',
  };
  const storedDuplicateRun = {
    ...openRun,
    history_id: UUID_RUN,
    uuid: UUID_RUN,
    name: 'Stale stored run copy',
    json_body: '{"live":1}',
    owner_window_id: 'win-1',
    owner_tab_id: 1,
    active_in_window: true,
    closed_at: now - 1000,
  };
  const storedClosed = {
    id: 2,
    history_id: UUID_CLOSED,
    name: 'Closed tab',
    color: 2,
    closed_at: now - 2000,
    owner_window_id: 'win-2',
    owner_tab_id: 9,
    active_in_window: false,
    request: sampleSavedRequest(),
    json_body: '{"closed":true}',
  };
  const archived = [
    { id: UUID_ARCH_1, archived_at: '2026-12-01T00:00:00.000Z', request: sampleArchivedRequest() },
  ];
  const tagColors = JSON.stringify([{ name: 'auth', color: '#ABCDEF' }]);
  const retention = { mode: 'entries', entries: 50 };

  const both = buildExportPayload({
    includeHistory: true,
    includeArchive: true,
    openTabs: [openUnsaved, openRun],
    storedHistory: [storedDuplicateRun, storedClosed],
    archived,
    retention,
    tagColors,
    now,
  });

  assert.equal(both.format, EXPORT_FORMAT);
  assert.equal(both.version, EXPORT_VERSION);
  assert.equal(both.history.length, 3);
  assert.deepEqual(both.history.map(item => item.uuid), [UUID_OPEN_UNSAVED, UUID_RUN, UUID_CLOSED]);
  assert.equal(both.history[0].closed_at, now);
  assert.equal(both.history[1].name, 'Live copy');
  assert.equal(both.history[1].json_body, '{"live":2}');
  assert.equal(both.history[2].owner_window_id, undefined);
  assert.equal(both.history[2].owner_tab_id, undefined);
  assert.equal(both.history[2].active_in_window, undefined);
  assert.equal(both.history[2].history_id, undefined);
  assert.deepEqual(both.history[0].request.tags, [{ name: 'Auth', color: '#ABCDEF' }]);
  assert.equal(both.archive.length, 1);
  assert.equal(both.archive[0].uuid, UUID_ARCH_1);
  assert.deepEqual(both.archive[0].request.tags, [{ name: 'Auth', color: '#ABCDEF' }]);

  const historyOnly = buildExportPayload({
    includeHistory: true,
    includeArchive: false,
    openTabs: [openUnsaved],
    archived,
    retention,
    now,
  });
  assert.equal(Object.hasOwn(historyOnly, 'history'), true);
  assert.equal(Object.hasOwn(historyOnly, 'archive'), false);

  const archiveOnly = buildExportPayload({
    includeHistory: false,
    includeArchive: true,
    openTabs: [openUnsaved],
    archived,
    retention,
    now,
  });
  assert.equal(Object.hasOwn(archiveOnly, 'history'), false);
  assert.equal(Object.hasOwn(archiveOnly, 'archive'), true);

  // Search export with pruneHistory=false preserves old closed items even past retention limit.
  const searchExport = buildExportPayload({
    includeHistory: true,
    includeArchive: false,
    openTabs: [],
    storedHistory: [{ ...storedClosed, closed_at: 100 }],
    retention: { mode: 'days', days: 1 },
    pruneHistory: false,
    now,
  });
  assert.equal(searchExport.history.length, 1);
});

test('parseImportPayload round-trips valid exports and rejects malformed payloads', () => {
  const payload = buildExportPayload({
    includeHistory: true,
    includeArchive: true,
    openTabs: [{
      id: 0,
      uuid: UUID_BIN_TAB,
      name: 'Upload',
      color: 3,
      request: sampleSavedRequest({ body_format: 'binary' }),
      json_body: '',
      attachment: {
        name: 'payload.bin',
        type: 'application/octet-stream',
        last_modified: 1700,
        data: 'data:application/octet-stream;base64,AP8=',
      },
    }],
    archived: [{
      id: UUID_ARCH_BIN,
      archived_at: '2026-12-01T12:00:00Z',
      request: sampleArchivedRequest({
        body_format: 'binary',
        body: {
          name: 'arch.bin',
          type: 'application/octet-stream',
          last_modified: 1701,
          data: 'data:application/octet-stream;base64,AQID',
        },
      }),
    }],
    now: 5000,
  });

  const parsed = parseImportPayload(JSON.stringify(payload), 6000);
  assert.equal(parsed.history.length, 1);
  assert.equal(parsed.history[0].uuid, UUID_BIN_TAB);
  assert.equal(parsed.history[0].attachment.name, 'payload.bin');
  assert.equal(parsed.archive.length, 1);
  assert.equal(parsed.archive[0].id, UUID_ARCH_BIN);
  assert.equal(parsed.archive[0].request.body.name, 'arch.bin');

  assert.throws(() => parseImportPayload('{not json'), /valid JSON/);
  assert.throws(() => parseImportPayload(JSON.stringify({ format: 'other', version: 1, history: [] })), /HTTP Client export/);
  assert.throws(() => parseImportPayload(JSON.stringify({ format: EXPORT_FORMAT, version: 2, history: [] })), /version/);
  assert.throws(() => parseImportPayload(JSON.stringify({ format: EXPORT_FORMAT, version: EXPORT_VERSION })), /doesn’t contain/);
  assert.throws(() => parseImportPayload(JSON.stringify({ format: EXPORT_FORMAT, version: EXPORT_VERSION, history: 'bad' })), /Invalid history list/);
  assert.throws(() => parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    archive: [{ id: UUID_ARCH_1, request: sampleArchivedRequest({ method: 'BOGUS' }) }],
  })), /Invalid HTTP method/);
  assert.throws(() => parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    archive: [{ id: UUID_ARCH_1, request: sampleArchivedRequest({ timeout_ms: 1500 }) }],
  })), /Invalid timeout/);
  assert.throws(() => parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    history: [{ uuid: UUID_CLOSED, color: 0, request: sampleSavedRequest({ headers: { rows: [{ name: 'A', value: 'B', inherited: 'yes' }], dismissed: [] } }) }],
  })), /Invalid header row/);
  assert.throws(() => parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    history: [{ uuid: '0', color: 0, request: sampleSavedRequest() }],
  })), /Invalid UUID/);
  assert.throws(() => parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    history: [{ uuid: UUID_CLOSED, archive_id: 'not-a-uuid', color: 0, request: sampleSavedRequest() }],
  })), /Invalid archive link/);
  assert.throws(() => parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    archive: [{ uuid: 'not-a-uuid', request: sampleArchivedRequest() }],
  })), /Invalid UUID/);
  assert.throws(() => parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    history: [{
      uuid: UUID_CLOSED,
      color: 0,
      request: sampleSavedRequest({ body_format: 'binary' }),
      attachment: { name: 'bad.bin', type: 'application/octet-stream', data: 'data:application/octet-stream;base64,!!!' },
    }],
  })), /Invalid binary attachment payload/);
  const uppercaseUuid = UUID_CLOSED.toUpperCase();
  const normalizedUpper = parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    history: [{ uuid: uppercaseUuid, archive_id: UUID_ARCH_1.toUpperCase(), color: 0, request: sampleSavedRequest() }],
  }), 6000);
  assert.equal(normalizedUpper.history[0].uuid, UUID_CLOSED);
  assert.equal(normalizedUpper.history[0].archive_id, UUID_ARCH_1);
});

test('applyImportData add mode deduplicates by uuid across open tabs, history, archive, and file duplicates', () => {
  const now = 50 * DAY_MS;
  const openTab = {
    id: 0,
    uuid: UUID_OPEN_UNSAVED,
    name: 'Open unsaved',
    color: 0,
    request: sampleSavedRequest(),
    json_body: '{}',
  };
  const existingClosed = {
    id: 5,
    uuid: UUID_EXISTING_CLOSED,
    history_id: UUID_EXISTING_CLOSED,
    name: 'Existing closed',
    color: 1,
    archive_id: UUID_EXISTING_ARCH,
    closed_at: now - 5000,
    request: sampleSavedRequest(),
    json_body: '{}',
  };
  const existingArchive = [
    { id: UUID_EXISTING_ARCH, archived_at: '2026-12-01T00:00:00Z', request: sampleArchivedRequest() },
  ];

  const rawImport = buildExportPayload({
    includeHistory: true,
    includeArchive: true,
    openTabs: [
      openTab,
      { id: 0, uuid: UUID_NEW_HIST, name: 'New imported', color: 2, archive_id: UUID_NEW_ARCH, request: sampleSavedRequest({ tags: [{ name: 'ImportedTag', color: '#22C55E' }] }), json_body: '{"new":true}' },
    ],
    storedHistory: [
      existingClosed,
      { ...existingClosed, uuid: UUID_NEW_HIST, history_id: UUID_NEW_HIST },
    ],
    archived: [
      existingArchive[0],
      { id: UUID_NEW_ARCH, archived_at: '2026-12-02T00:00:00Z', request: sampleArchivedRequest({ name: 'New archived' }) },
    ],
    now,
  });
  // Inject extra duplicate entries to exercise in-file deduplication for both collections.
  rawImport.history.push(structuredClone(rawImport.history[1]));
  rawImport.archive.push(structuredClone(rawImport.archive[1]));

  const parsed = parseImportPayload(JSON.stringify(rawImport), now);
  const result = applyImportData({
    parsed,
    mode: 'add',
    existingHistory: [existingClosed],
    existingArchive,
    openTabs: [openTab],
    nextTabId: 8,
    retention: { mode: 'entries', entries: 50 },
    isolateOpenTabs: false,
    now,
  });

  assert.equal(result.archiveChanged, true);
  assert.equal(result.historyChanged, true);
  assert.deepEqual(result.nextArchive.map(entry => entry.id), [UUID_EXISTING_ARCH, UUID_NEW_ARCH]);
  assert.deepEqual(result.nextHistory.map(entry => entry.uuid), [UUID_NEW_HIST, UUID_EXISTING_CLOSED]);
  assert.equal(result.nextHistory[0].id, 8);
  assert.equal(result.nextHistory[0].archive_id, UUID_NEW_ARCH);
  assert.equal(result.counts.added_history, 1);
  assert.equal(result.counts.skipped_history, 3);
  assert.equal(result.counts.added_archive, 1);
  assert.equal(result.counts.skipped_archive, 2);
  assert.equal(result.counts.pruned_history, 0);
  assert.deepEqual(result.importedTags.map(tag => tag.name), ['Auth', 'ImportedTag']);
});

test('applyImportData replace mode replaces only included sections, clears stale archive links, avoids open tab duplication, and reports retention pruning', () => {
  const now = 50 * DAY_MS;
  const openTab = {
    id: 0,
    uuid: UUID_OPEN_UNSAVED,
    name: 'Currently open',
    color: 0,
    request: sampleSavedRequest(),
    json_body: '{}',
  };
  const existingHistory = [
    {
      id: 2,
      uuid: UUID_KEPT_CLOSED,
      history_id: UUID_KEPT_CLOSED,
      archive_id: UUID_OLD_ARCH,
      closed_at: now - 1000,
      request: sampleSavedRequest(),
      json_body: '{}',
    },
  ];
  const existingArchive = [
    { id: UUID_OLD_ARCH, archived_at: '2026-11-01T00:00:00Z', request: sampleArchivedRequest() },
  ];

  // 1. Archive-only replace clears stale archive_id references on existing history without deleting history items.
  const archiveOnlyParsed = parseImportPayload(JSON.stringify(buildExportPayload({
    includeHistory: false,
    includeArchive: true,
    archived: [{ id: UUID_FRESH_ARCH, archived_at: '2026-12-05T00:00:00Z', request: sampleArchivedRequest() }],
    now,
  })), now);

  const archiveReplace = applyImportData({
    parsed: archiveOnlyParsed,
    mode: 'replace',
    existingHistory,
    existingArchive,
    openTabs: [openTab],
    retention: { mode: 'entries', entries: 20 },
    isolateOpenTabs: true,
    now,
  });
  assert.equal(archiveReplace.archiveChanged, true);
  assert.equal(archiveReplace.historyChanged, true);
  assert.deepEqual(archiveReplace.nextArchive.map(entry => entry.id), [UUID_FRESH_ARCH]);
  assert.equal(archiveReplace.nextHistory[0].archive_id, undefined);
  assert.equal(archiveReplace.counts.has_history, false);
  assert.equal(archiveReplace.counts.has_archive, true);

  // 2. History replace skips open-tab UUIDs, reports retention-pruned imported items, and omits tags from pruned rows.
  const historyOnlyParsed = parseImportPayload(JSON.stringify(buildExportPayload({
    includeHistory: true,
    includeArchive: false,
    openTabs: [
      openTab,
      { id: 0, uuid: UUID_KEPT_RETENTION, color: 1, request: sampleSavedRequest({ tags: [{ name: 'KeptTag', color: '#111111' }] }), json_body: '{}', closed_at: now },
      { id: 1, uuid: UUID_DROPPED_RETENTION, color: 2, request: sampleSavedRequest({ tags: [{ name: 'DroppedTag', color: '#222222' }] }), json_body: '{}', closed_at: now - 10 * DAY_MS },
    ],
    now,
  })), now);

  const historyReplace = applyImportData({
    parsed: historyOnlyParsed,
    mode: 'replace',
    existingHistory,
    existingArchive,
    openTabs: [openTab],
    retention: { mode: 'entries', entries: 1 },
    isolateOpenTabs: false,
    now,
  });
  assert.equal(historyReplace.archiveChanged, false);
  assert.equal(historyReplace.historyChanged, true);
  assert.deepEqual(historyReplace.nextHistory.map(entry => entry.uuid), [UUID_KEPT_RETENTION]);
  assert.equal(historyReplace.nextHistory[0].id, 1);
  assert.equal(historyReplace.counts.added_history, 2);
  assert.equal(historyReplace.counts.skipped_history, 1);
  assert.equal(historyReplace.counts.pruned_history, 1);
  assert.deepEqual(historyReplace.importedTags.map(tag => tag.name), ['KeptTag']);

  // 3. When retention is 0 entries, tags from discarded imported history rows are not added to importedTags.
  const zeroRetention = applyImportData({
    parsed: historyOnlyParsed,
    mode: 'replace',
    existingHistory,
    existingArchive,
    openTabs: [openTab],
    retention: { mode: 'entries', entries: 0 },
    isolateOpenTabs: true,
    now,
  });
  assert.deepEqual(zeroRetention.nextHistory, []);
  assert.equal(zeroRetention.counts.pruned_history, 2);
  assert.deepEqual(zeroRetention.importedTags, []);
});

test('parseImportPayload rejects u32-overflowing colors and header indices that fail Rust deserialization', () => {
  const maxU32 = 0xffffffff;
  const overU32 = 0x100000000;

  const valid = parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    history: [{
      uuid: UUID_CLOSED,
      color: maxU32,
      request: sampleSavedRequest({
        headers: {
          rows: [{ name: 'Accept', value: 'application/json', default_index: maxU32, inherited: true }],
          dismissed: [maxU32],
        },
      }),
    }],
  }));
  assert.equal(valid.history[0].color, maxU32);
  assert.equal(valid.history[0].request.headers.rows[0].default_index, maxU32);
  assert.deepEqual(valid.history[0].request.headers.dismissed, [maxU32]);

  assert.throws(() => parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    history: [{ uuid: UUID_CLOSED, color: overU32, request: sampleSavedRequest() }],
  })), /Invalid tab color/);

  assert.throws(() => parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    history: [{
      uuid: UUID_CLOSED,
      color: 0,
      request: sampleSavedRequest({
        headers: {
          rows: [{ name: 'Accept', value: 'application/json', default_index: overU32, inherited: true }],
          dismissed: [],
        },
      }),
    }],
  })), /Invalid header row/);

  assert.throws(() => parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    history: [{
      uuid: UUID_CLOSED,
      color: 0,
      request: sampleSavedRequest({ headers: { rows: [], dismissed: [overU32] } }),
    }],
  })), /Invalid dismissed header index/);
});

test('applyImportData and writeSharedHistoryStrict share one retention clock across day cutoffs', async () => {
  const importNow = 100 * DAY_MS;
  const retention = { mode: 'days', days: 1 };
  const parsed = parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    history: [{
      uuid: UUID_KEPT_RETENTION,
      color: 0,
      closed_at: importNow - DAY_MS + 1,
      request: sampleSavedRequest({ tags: [{ name: 'BoundaryTag', color: '#22C55E' }] }),
      json_body: '{}',
    }],
  }), importNow);

  const plan = applyImportData({
    parsed,
    mode: 'replace',
    retention,
    isolateOpenTabs: true,
    now: importNow,
  });
  const { db } = makeDb();
  const committed = await writeSharedHistoryStrict(db, plan.nextHistory, retention, importNow);

  assert.equal(plan.counts.pruned_history, 0);
  assert.deepEqual(plan.importedTags.map(tag => tag.name), ['BoundaryTag']);
  assert.deepEqual(committed.retained.map(entry => entry.uuid), [UUID_KEPT_RETENTION]);
});

test('selectSearchSnapshotForExport excludes unsent open tabs and deleted rows and surfaces only selected close-update failures', () => {
  const snapshot = {
    openTabs: [
      { rowIds: ['open:0', 'history:0'], item: { id: 0, uuid: UUID_OPEN_UNSAVED, json_body: '{"open":true}' } },
    ],
    history: [
      { rowIds: [`history:${UUID_CLOSED}`], item: { id: 1, uuid: UUID_CLOSED, json_body: '{"kept":true}' } },
      { rowIds: [`history:${UUID_DROPPED_RETENTION}`], item: { id: 2, uuid: UUID_DROPPED_RETENTION, json_body: '' } },
    ],
    archive: [
      { rowIds: [`archive:${UUID_ARCH_1}`], item: { id: UUID_ARCH_1, request: sampleArchivedRequest() } },
    ],
    failedCloseErrors: new Map([
      [`history:${UUID_DROPPED_RETENTION}`, 'Could not save a recently closed request because browser storage is full.'],
    ]),
    tagColors: '[]',
  };

  // Selecting only an unsent open tab rejects because only saved history and archived requests can be exported.
  assert.throws(
    () => selectSearchSnapshotForExport(snapshot, ['open:0']),
    /Only saved history and archived requests can be exported/,
  );

  // Selecting remaining non-failing saved rows ignores unsent open tabs and deleted failed rows and succeeds.
  const filtered = selectSearchSnapshotForExport(snapshot, ['open:0', `history:${UUID_CLOSED}`]);
  assert.equal(Object.hasOwn(filtered, 'openTabs'), false);
  assert.deepEqual(filtered.history.map(entry => entry.uuid), [UUID_CLOSED]);
  assert.deepEqual(filtered.archive, []);
  assert.equal(filtered.tagColors, '[]');

  // Including the row whose delayed close patch failed surfaces the error.
  assert.throws(
    () => selectSearchSnapshotForExport(snapshot, ['open:0', `history:${UUID_DROPPED_RETENTION}`]),
    /browser storage is full/,
  );

  // Also works without rowIds filter (exports everything and still surfaces failure).
  assert.throws(() => selectSearchSnapshotForExport(snapshot), /browser storage is full/);
});

test('findAffectedCloseFailure ignores retention-expired rows, survives archive-only Replace, and omits close_token in export', () => {
  const exportNow = 100 * DAY_MS;
  const retention = { mode: 'days', days: 1 };
  const expiredEntry = {
    id: 0,
    uuid: UUID_DROPPED_RETENTION,
    history_id: UUID_DROPPED_RETENTION,
    close_token: 'tok-expired',
    closed_at: exportNow - 2 * DAY_MS,
    request: sampleSavedRequest(),
    json_body: '',
  };
  const retainedEntry = {
    id: 1,
    uuid: UUID_KEPT_RETENTION,
    history_id: UUID_KEPT_RETENTION,
    archive_id: UUID_OLD_ARCH,
    close_token: 'tok-retained',
    closed_at: exportNow - 1000,
    request: sampleSavedRequest(),
    json_body: '',
  };
  const failed = new Map([
    [UUID_DROPPED_RETENTION, { closeToken: 'tok-expired', message: 'Expired failure' }],
    [UUID_KEPT_RETENTION, { closeToken: 'tok-retained', message: 'Retained failure' }],
  ]);

  // 1. Pruned expired entry does not trigger failure once retention removes it; surviving entry does.
  const onlyExpired = pruneClosedTabs([expiredEntry], retention, exportNow);
  assert.equal(onlyExpired.length, 0);
  assert.equal(findAffectedCloseFailure(onlyExpired, failed), null);

  // 2. Archive-only Replace clears stale archive_id without stripping close_token on history rows.
  const archiveReplace = parseImportPayload(JSON.stringify(buildExportPayload({
    includeHistory: false,
    includeArchive: true,
    archived: [{ id: UUID_FRESH_ARCH, archived_at: '2026-12-05T00:00:00Z', request: sampleArchivedRequest() }],
    now: exportNow,
  })), exportNow);
  const applied = applyImportData({
    parsed: archiveReplace,
    mode: 'replace',
    existingHistory: [retainedEntry],
    existingArchive: [{ id: UUID_OLD_ARCH, archived_at: '2026-12-01T00:00:00Z', request: sampleArchivedRequest() }],
    now: exportNow,
  });
  assert.equal(applied.counts.has_history, false);
  assert.equal(applied.nextHistory[0].archive_id, undefined);
  assert.equal(applied.nextHistory[0].close_token, 'tok-retained');
  assert.equal(findAffectedCloseFailure(applied.nextHistory, failed), 'Retained failure');

  // 3. Export payload never emits internal close_token metadata.
  const payload = buildExportPayload({
    includeHistory: true,
    includeArchive: false,
    storedHistory: [retainedEntry],
    pruneHistory: false,
    now: exportNow,
  });
  assert.equal(Object.hasOwn(payload.history[0], 'close_token'), false);
});

test('incomplete close_token rows block cross-window export and high foreign tab IDs allocate locally', () => {
  const incomplete = {
    id: 4294967293,
    uuid: UUID_KEPT_RETENTION,
    history_id: UUID_KEPT_RETENTION,
    close_token: 'other-window-tok',
    closed_at: 1000,
    request: sampleSavedRequest(),
    json_body: '',
  };

  // Even with an empty local failure map/set (another window), close_token blocks export.
  assert.equal(findAffectedCloseFailure([incomplete], new Map()), INCOMPLETE_HISTORY_ERROR);
  assert.throws(
    () => selectSearchSnapshotForExport({
      openTabs: [],
      history: [{ rowIds: [`history:${UUID_KEPT_RETENTION}`], item: incomplete }],
      archive: [],
      failedCloseErrors: new Map(),
      tagColors: '',
    }, [`history:${UUID_KEPT_RETENTION}`]),
    new RegExp(INCOMPLETE_HISTORY_ERROR.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')),
  );

  // Clearing close_token and excluding failed row allows export.
  const finished = { ...incomplete };
  delete finished.close_token;
  assert.equal(findAffectedCloseFailure([finished], new Map()), null);

  // Imported high tab ID 4294967293 is never preserved in either isolateOpenTabs mode.
  const parsed = parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    history: [{
      uuid: UUID_NEW_HIST,
      id: 4294967293,
      color: 0,
      closed_at: 5000,
      request: sampleSavedRequest(),
      json_body: '{}',
    }],
  }), 5000);
  const isolated = applyImportData({
    parsed,
    mode: 'replace',
    openTabs: [{ id: 0, uuid: UUID_OPEN_UNSAVED }],
    isolateOpenTabs: true,
    now: 5000,
  });
  const shared = applyImportData({
    parsed,
    mode: 'replace',
    openTabs: [{ id: 0, uuid: UUID_OPEN_UNSAVED }],
    nextTabId: 3,
    isolateOpenTabs: false,
    now: 5000,
  });
  assert.equal(isolated.nextHistory[0].id, 1);
  assert.equal(shared.nextHistory[0].id, 3);
});

test('computeReplacePreviewCounts deduplicates archive and tracks retention changes; revision stays internal to storage', () => {
  const t0 = 100 * DAY_MS;
  const retention = { mode: 'days', days: 1 };
  const parsed = parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    history: [
      { uuid: UUID_NEW_HIST, id: 0, color: 0, closed_at: t0 - DAY_MS + 1000, request: sampleSavedRequest(), json_body: '{"v":1}' },
      { uuid: UUID_KEPT_RETENTION, id: 1, color: 0, closed_at: t0 - 500, request: sampleSavedRequest(), json_body: '{"v":2}' },
    ],
    archive: [
      { id: UUID_NEW_ARCH, archived_at: '2026-12-01T00:00:00Z', request: sampleArchivedRequest() },
      { id: UUID_NEW_ARCH, archived_at: '2026-12-01T00:00:01Z', request: sampleArchivedRequest({ name: 'Duplicate id' }) },
      { id: UUID_FRESH_ARCH, archived_at: '2026-12-01T00:00:02Z', request: sampleArchivedRequest() },
    ],
  }), t0);

  const previewAtT0 = computeReplacePreviewCounts({ parsed, openTabs: [], retention, now: t0 });
  assert.deepEqual(previewAtT0, { replaceHistoryCount: 2, replaceArchiveCount: 2 });

  const previewExpired = computeReplacePreviewCounts({
    parsed,
    openTabs: [{ id: 0, uuid: UUID_KEPT_RETENTION }],
    retention,
    now: t0 + 5000,
  });
  assert.deepEqual(previewExpired, { replaceHistoryCount: 0, replaceArchiveCount: 2 });

  // Repeated replace imports stamp fresh revision strings that never leak into exports.
  const firstApply = applyImportData({ parsed, mode: 'replace', openTabs: [], retention, now: t0 });
  const secondApply = applyImportData({ parsed, mode: 'replace', openTabs: [], retention, now: t0 });
  assert.equal(typeof firstApply.nextHistory[0].revision, 'string');
  assert.notEqual(firstApply.nextHistory[0].revision, secondApply.nextHistory[0].revision);

  const reExport = buildExportPayload({
    includeHistory: true,
    includeArchive: false,
    storedHistory: firstApply.nextHistory,
    pruneHistory: false,
    now: t0,
  });
  assert.equal(Object.hasOwn(reExport.history[0], 'revision'), false);
});

test('add mode reports existing history entries evicted by retention limits before and after import', () => {
  const now = 100 * DAY_MS;
  const retentionEntries1 = { mode: 'entries', entries: 1 };
  const existing = [{
    id: 0,
    uuid: UUID_EXISTING_CLOSED,
    history_id: UUID_EXISTING_CLOSED,
    closed_at: now - 5000,
    request: sampleSavedRequest({ url: 'https://api.example/older-existing' }),
    json_body: '{}',
  }];
  const newerPayload = parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    history: [{
      uuid: UUID_NEW_HIST,
      id: 0,
      color: 0,
      closed_at: now - 1000,
      request: sampleSavedRequest({ url: 'https://api.example/newer-import' }),
      json_body: '{}',
    }],
  }), now);
  const olderPayload = parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    history: [{
      uuid: UUID_KEPT_CLOSED,
      id: 0,
      color: 0,
      closed_at: now - 10_000,
      request: sampleSavedRequest({ url: 'https://api.example/older-import' }),
      json_body: '{}',
    }],
  }), now);

  const previewNewer = computeImportPreview({
    parsed: newerPayload,
    existingHistory: existing,
    openTabs: [],
    retention: retentionEntries1,
    now,
  });
  assert.equal(previewNewer.addEvictedHistoryCount, 1);

  const appliedNewer = applyImportData({
    parsed: newerPayload,
    mode: 'add',
    existingHistory: existing,
    openTabs: [],
    retention: retentionEntries1,
    now,
  });
  assert.equal(appliedNewer.counts.added_history, 1);
  assert.equal(appliedNewer.counts.pruned_history, 0);
  assert.equal(appliedNewer.counts.evicted_history, 1);
  assert.deepEqual(appliedNewer.nextHistory.map(item => item.uuid), [UUID_NEW_HIST]);

  // Importing an item older than the retained existing one prunes the incoming item and evicts 0 existing items.
  const previewOlder = computeImportPreview({
    parsed: olderPayload,
    existingHistory: existing,
    openTabs: [],
    retention: retentionEntries1,
    now,
  });
  assert.equal(previewOlder.addEvictedHistoryCount, 0);

  const appliedOlder = applyImportData({
    parsed: olderPayload,
    mode: 'add',
    existingHistory: existing,
    openTabs: [],
    retention: retentionEntries1,
    now,
  });
  assert.equal(appliedOlder.counts.pruned_history, 1);
  assert.equal(appliedOlder.counts.evicted_history, 0);
  assert.deepEqual(appliedOlder.nextHistory.map(item => item.uuid), [UUID_EXISTING_CLOSED]);
});

test('commitImportToDatabase commits and rolls back archive + history atomically and round-trips Blobs via exportEntriesToPayload', async () => {
  const now = 100 * DAY_MS;
  const { idb, db } = makeDb();

  // Seed one initial archive item.
  const { id: initialArchId } = await archiveRequest(db, sampleArchivedRequest({ name: 'Initial' }));
  assert.equal((await readArchive(db)).length, 1);

  const binBytes = new Uint8Array([0, 15, 128, 255]);
  const parsed = parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    history: [{
      uuid: UUID_NEW_HIST,
      id: 0,
      color: 0,
      closed_at: now,
      request: sampleSavedRequest({ body_format: 'binary' }),
      json_body: '',
      attachment: {
        name: 'hist.bin',
        type: 'application/octet-stream',
        last_modified: 1234,
        data: 'data:application/octet-stream;base64,AA+A/w==',
      },
    }],
    archive: [{
      id: UUID_NEW_ARCH,
      archived_at: '2026-12-01T00:00:00Z',
      request: sampleArchivedRequest({
        name: 'Imported arch',
        body_format: 'binary',
        body: {
          name: 'arch.bin',
          type: 'application/octet-stream',
          last_modified: 5678,
          data: 'data:application/octet-stream;base64,AA+A/w==',
        },
      }),
    }],
  }), now);

  // 1. Failing history write inside commitImportToDatabase rolls back archive writes atomically while concurrent archiveRequest succeeds.
  idb.setFailWrite(({ storeName }) => {
    if (storeName === STORE_HISTORY) {
      const error = new Error('Quota exceeded');
      error.name = 'QuotaExceededError';
      return error;
    }
    return null;
  });

  const failingImport = commitImportToDatabase(db, {
    parsed,
    mode: 'add',
    openTabs: [],
    retention: { mode: 'entries', entries: 20 },
    windowId: 'win-a',
    now,
  });
  const concurrentSave = archiveRequest(db, sampleArchivedRequest({ name: 'Concurrent save' }));

  await assert.rejects(failingImport, error => error.name === 'QuotaExceededError');
  const { id: concurrentId } = await concurrentSave;
  idb.setFailWrite(null);

  const afterFailureArchive = await readArchive(db);
  assert.deepEqual(afterFailureArchive.map(item => item.request.name), ['Initial', 'Concurrent save']);
  assert.ok(afterFailureArchive.some(item => item.id === initialArchId));
  assert.ok(afterFailureArchive.some(item => item.id === concurrentId));
  assert.deepEqual(await readSharedHistory(db), []);

  // 2. Successful commit stores native Blob attachments and re-exports them as data URLs without internal revisions.
  const committed = await commitImportToDatabase(db, {
    parsed,
    mode: 'add',
    openTabs: [],
    retention: { mode: 'entries', entries: 20 },
    windowId: 'win-a',
    now,
  });
  assert.equal(committed.stalePreview, null);
  const storedHistory = await readSharedHistory(db);
  const storedArchive = await readArchive(db);
  assert.equal(storedHistory.length, 1);
  assert.ok(storedHistory[0].attachment.blob instanceof Blob);
  assert.deepEqual(new Uint8Array(await storedHistory[0].attachment.blob.arrayBuffer()), binBytes);
  const importedArch = storedArchive.find(entry => entry.id === UUID_NEW_ARCH);
  assert.ok(importedArch.request.body.blob instanceof Blob);
  assert.deepEqual(new Uint8Array(await importedArch.request.body.blob.arrayBuffer()), binBytes);

  const reExport = await exportEntriesToPayload({
    includeHistory: true,
    includeArchive: true,
    storedHistory,
    archived: storedArchive,
    retention: { mode: 'entries', entries: 20 },
    now,
  });
  assert.equal(Object.hasOwn(reExport.archive[0], 'revision'), false);
  assert.equal(Object.hasOwn(reExport.history[0], 'revision'), false);
  assert.equal(reExport.history[0].attachment.blob, undefined);
  assert.ok(reExport.history[0].attachment.data.startsWith('data:'));

  // Round-trip prepareImportForStorage back to Blob.
  const reparsed = parseImportPayload(JSON.stringify(reExport), now);
  const reprepared = prepareImportForStorage(reparsed);
  assert.ok(reprepared.history[0].attachment.blob instanceof Blob);
  assert.deepEqual(new Uint8Array(await reprepared.history[0].attachment.blob.arrayBuffer()), binBytes);

  // 3. Stale preview detection returns stalePreview without modifying IDB.
  const staleResult = await commitImportToDatabase(db, {
    parsed,
    mode: 'replace',
    openTabs: [],
    retention: { mode: 'entries', entries: 20 },
    windowId: 'win-a',
    now,
    expectedPreview: { replaceHistoryCount: 99, replaceArchiveCount: 99 },
  });
  assert.equal(staleResult.stalePreview.replaceHistoryCount, 1);
  assert.equal(staleResult.stalePreview.replaceArchiveCount, 1);
  assert.equal(typeof staleResult.stalePreview.historyFingerprint, 'string');
  assert.equal(typeof staleResult.stalePreview.archiveFingerprint, 'string');
  assert.equal((await readArchive(db)).length, 3);

  // 4. IDB read error during commitImportToDatabase rejects cleanly without swallowing.
  idb.setFailRead(new Error('IDB read broken'));
  await assert.rejects(
    commitImportToDatabase(db, {
      parsed,
      mode: 'add',
      openTabs: [],
      retention: { mode: 'entries', entries: 20 },
      windowId: 'win-a',
      now,
    }),
    /IDB read broken/,
  );
  idb.setFailRead(null);
});

test('selectSearchSnapshotItem returns frozen search results for preview and rejects stale search IDs', () => {
  const snapshot = {
    searchId: 7,
    openTabs: [
      { rowIds: ['open:2', 'history:uuid-open'], item: { id: 2, uuid: 'uuid-open', request: { method: 'GET', url: 'https://api.example/open' } } },
    ],
    history: [
      { rowIds: ['history:uuid-hist'], item: { id: 1, uuid: 'uuid-hist', history_id: 'uuid-hist', revision: 'rev-h1', request: { method: 'POST', url: 'https://api.example/hist' } } },
    ],
    archive: [
      { rowIds: ['archive:arch-1'], item: { id: 'arch-1', revision: 'rev-a1', request: { method: 'GET', url: 'https://api.example/orig', headers: 'X-Ver: 1', body_format: 'json', body: '{"v":1}' } } },
    ],
  };

  assert.deepEqual(
    selectSearchSnapshotItem(snapshot, { searchId: 7, list: 'history', id: '2', openTab: 2 }),
    { source: 'open', item: snapshot.openTabs[0].item },
  );
  assert.deepEqual(
    selectSearchSnapshotItem(snapshot, { searchId: 7, list: 'history', id: 'uuid-hist', openTab: null }),
    { source: 'history', item: snapshot.history[0].item },
  );
  assert.deepEqual(
    selectSearchSnapshotItem(snapshot, { searchId: 7, list: 'archive', id: 'arch-1', openTab: null }),
    { source: 'archive', item: snapshot.archive[0].item },
  );

  assert.throws(
    () => selectSearchSnapshotItem(snapshot, { searchId: 8, list: 'archive', id: 'arch-1' }),
    /no longer available/,
  );
  assert.throws(
    () => selectSearchSnapshotItem(snapshot, { searchId: 7, list: 'archive', id: 'missing-id' }),
    /no longer available/,
  );
});

test('archive-only Replace rolls back archive replacement and history link cleanup atomically in IDB', async () => {
  const now = 100 * DAY_MS;
  const { idb, db } = makeDb();

  const { id: existingArchId } = await archiveRequest(db, sampleArchivedRequest({ name: 'Existing Arch' }));
  const linkedHistory = [{
    id: 0,
    uuid: UUID_EXISTING_CLOSED,
    history_id: UUID_EXISTING_CLOSED,
    archive_id: existingArchId,
    revision: 'hist-rev-1',
    closed_at: now,
    request: sampleSavedRequest(),
    json_body: '{}',
  }];
  await writeSharedHistoryStrict(db, linkedHistory, { mode: 'entries', entries: 20 }, now);

  const parsed = parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    archive: [{ uuid: UUID_NEW_ARCH, archived_at: '2026-12-01T00:00:00Z', request: sampleArchivedRequest({ name: 'Replacement Arch' }) }],
  }), now);

  // If archive write fails, history keeps archive_id linked.
  idb.setFailWrite(({ storeName }) => {
    if (storeName === STORE_ARCHIVE) {
      const error = new Error('Quota exceeded');
      error.name = 'QuotaExceededError';
      return error;
    }
    return null;
  });
  await assert.rejects(
    commitImportToDatabase(db, {
      parsed,
      mode: 'replace',
      openTabs: [],
      retention: { mode: 'entries', entries: 20 },
      windowId: 'win-a',
      now,
    }),
    error => error.name === 'QuotaExceededError',
  );
  assert.equal((await readArchive(db)).map(item => item.id).includes(existingArchId), true);
  assert.equal((await readSharedHistory(db))[0].archive_id, existingArchId);

  // If archive write succeeds and history link cleanup fails in the same transaction, BOTH roll back atomically.
  idb.setFailWrite(({ storeName }) => {
    if (storeName === STORE_HISTORY) {
      const error = new Error('Quota exceeded');
      error.name = 'QuotaExceededError';
      return error;
    }
    return null;
  });
  await assert.rejects(
    commitImportToDatabase(db, {
      parsed,
      mode: 'replace',
      openTabs: [],
      retention: { mode: 'entries', entries: 20 },
      windowId: 'win-a',
      now,
    }),
    error => error.name === 'QuotaExceededError',
  );
  idb.setFailWrite(null);
  assert.deepEqual((await readArchive(db)).map(item => item.request.name), ['Existing Arch']);
  assert.equal((await readSharedHistory(db))[0].archive_id, existingArchId);

  // When both succeed, archive replaces and history archive_id clears atomically.
  const succeeded = await commitImportToDatabase(db, {
    parsed,
    mode: 'replace',
    openTabs: [],
    retention: { mode: 'entries', entries: 20 },
    windowId: 'win-a',
    now,
  });
  assert.equal(succeeded.archiveChanged, true);
  assert.equal(succeeded.historyChanged, true);
  assert.deepEqual((await readArchive(db)).map(item => item.request.name), ['Replacement Arch']);
  assert.equal((await readSharedHistory(db))[0].archive_id, undefined);
});

test('createPendingImportController binds queued Replace to the confirmed file and discards stale slow file reads', async () => {
  const controller = createPendingImportController();
  const serialize = createMutex();

  // Hold the mutex to simulate a queued Replace waiting behind another storage write.
  let releaseBlocker;
  const blockerDone = serialize(() => new Promise(resolve => {
    releaseBlocker = resolve;
  }));
  while (!releaseBlocker) await Promise.resolve();

  // Start reading first.json slowly, then pick & confirm second.json before first.json finishes.
  const selectionFirst = controller.beginSelection();
  assert.equal(selectionFirst, 1);
  const selectionSecond = controller.beginSelection();
  assert.equal(selectionSecond, 2);

  assert.equal(controller.isCurrentSelection(selectionFirst), false);
  assert.equal(controller.isCurrentSelection(selectionSecond), true);
  assert.equal(controller.setReady(selectionSecond, { fileName: 'second.json', parsed: { history: [] } }), true);

  // Start applying second.json; queued behind blockerDone.
  const applyToken = controller.beginApply();
  assert.ok(applyToken);
  assert.equal(applyToken.pending.fileName, 'second.json');
  assert.equal(controller.isApplying(), true);
  assert.equal(controller.beginSelection(), null);

  let appliedFileName = null;
  const queuedApply = serialize(() => {
    if (!controller.isCurrentApply(applyToken)) return;
    appliedFileName = applyToken.pending.fileName;
    controller.finishApply(applyToken, true);
  });

  // Slow first.json completes or fails while Replace is queued: it must be ignored completely.
  assert.equal(controller.isCurrentSelection(selectionFirst), false);
  assert.equal(controller.setReady(selectionFirst, { fileName: 'first.json', parsed: { history: [] } }), false);
  assert.equal(controller.setFailed(selectionFirst), false);
  assert.equal(controller.isCurrentApply(applyToken), true);

  releaseBlocker();
  await blockerDone;
  await queuedApply;
  assert.equal(appliedFileName, 'second.json');
  assert.equal(controller.isApplying(), false);

  // Retryable re-confirmation retains pending import when finishApply(..., false) is called, and cancel invalidates queued apply.
  const selectionThird = controller.beginSelection();
  assert.equal(controller.setReady(selectionThird, { fileName: 'third.json', parsed: { history: [] } }), true);
  const retryToken = controller.beginApply();
  assert.equal(controller.isCurrentApply(retryToken), true);
  controller.finishApply(retryToken, false);
  assert.equal(controller.isApplying(), false);

  const reconfirmedToken = controller.beginApply();
  assert.equal(reconfirmedToken.pending.fileName, 'third.json');
  controller.cancel();
  assert.equal(controller.isCurrentApply(reconfirmedToken), false);
  controller.finishApply(reconfirmedToken, false);
  assert.equal(controller.beginApply(), null);
});

test('recovered incomplete_close rows block history and search export, survive archive-only Replace, and unblock when excluded', () => {
  const now = 100 * DAY_MS;
  const completeRow = {
    id: 0,
    uuid: UUID_CLOSED,
    history_id: UUID_CLOSED,
    closed_at: now - 1000,
    request: sampleSavedRequest({ name: 'Complete' }),
    json_body: '{"ok":true}',
  };
  const incompleteRow = {
    id: 1,
    uuid: UUID_BIN_TAB,
    history_id: UUID_BIN_TAB,
    archive_id: UUID_EXISTING_ARCH,
    incomplete_close: true,
    closed_at: now - 500,
    request: sampleSavedRequest({ name: 'Incomplete Binary', body_format: 'binary' }),
    json_body: '',
  };

  assert.equal(
    findAffectedCloseFailure([completeRow, incompleteRow], new Map()),
    RECOVERED_INCOMPLETE_HISTORY_ERROR,
  );
  assert.equal(findAffectedCloseFailure([completeRow], new Map()), null);

  const snapshot = {
    openTabs: [],
    history: [
      { rowIds: [`history:${UUID_CLOSED}`], item: completeRow },
      { rowIds: [`history:${UUID_BIN_TAB}`], item: incompleteRow },
    ],
    archive: [],
    failedCloseErrors: new Map(),
    tagColors: '',
  };
  assert.throws(
    () => selectSearchSnapshotForExport(snapshot, [`history:${UUID_CLOSED}`, `history:${UUID_BIN_TAB}`]),
    /did not finish saving its body or attachment before its window closed/,
  );
  const filtered = selectSearchSnapshotForExport(snapshot, [`history:${UUID_CLOSED}`]);
  assert.deepEqual(filtered.history.map(entry => entry.uuid), [UUID_CLOSED]);

  // Archive-only Replace clears stale archive_id while preserving incomplete_close on untouched history rows.
  const archiveOnly = parseImportPayload(JSON.stringify(buildExportPayload({
    includeHistory: false,
    includeArchive: true,
    archived: [{ id: UUID_NEW_ARCH, archived_at: '2026-12-06T00:00:00Z', request: sampleArchivedRequest() }],
    now,
  })), now);
  const archiveReplaced = applyImportData({
    parsed: archiveOnly,
    mode: 'replace',
    existingHistory: [incompleteRow],
    existingArchive: [{ id: UUID_EXISTING_ARCH, archived_at: '2026-12-01T00:00:00Z', request: sampleArchivedRequest() }],
    now,
  });
  assert.equal(archiveReplaced.nextHistory[0].archive_id, undefined);
  assert.equal(archiveReplaced.nextHistory[0].incomplete_close, true);

  // Imported history entries never inherit internal incomplete_close or close_window_id fields.
  const parsedImport = parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    history: [{
      uuid: UUID_NEW_HIST,
      color: 0,
      closed_at: now,
      close_window_id: 'foreign-win',
      incomplete_close: true,
      incomplete_body: true,
      incomplete_parts: ['binary'],
      request: sampleSavedRequest(),
      json_body: '{}',
    }],
  }), now);
  const imported = applyImportData({ parsed: parsedImport, mode: 'add', now });
  assert.equal(imported.nextHistory[0].close_window_id, undefined);
  assert.equal(imported.nextHistory[0].incomplete_close, undefined);
  assert.equal(imported.nextHistory[0].incomplete_body, undefined);
  assert.equal(imported.nextHistory[0].incomplete_parts, undefined);

  // incomplete_body rows also block history and search export while keeping archive-only Replace safe.
  const incompleteBodyRow = { ...incompleteRow, incomplete_close: undefined, incomplete_body: true };
  assert.equal(
    findAffectedCloseFailure([completeRow, incompleteBodyRow], new Map()),
    INCOMPLETE_BODY_HISTORY_ERROR,
  );
  assert.throws(
    () => selectSearchSnapshotForExport({
      openTabs: [],
      history: [{ rowIds: [`history:${UUID_BIN_TAB}`], item: incompleteBodyRow }],
      archive: [],
      failedCloseErrors: new Map(),
      tagColors: '',
    }, [`history:${UUID_BIN_TAB}`]),
    /has not finished saving its body or attachment/,
  );
});

test('createPendingImportController suspends queued Replace across bfcache pagehide so user must confirm again', async () => {
  const controller = createPendingImportController();
  const serialize = createMutex();
  let releaseBlocker;
  const blockerDone = serialize(() => new Promise(resolve => {
    releaseBlocker = resolve;
  }));
  while (!releaseBlocker) await Promise.resolve();

  const selectionId = controller.beginSelection();
  assert.equal(controller.setReady(selectionId, { fileName: 'second.json', parsed: { history: [] } }), true);

  const applyToken = controller.beginApply('replace');
  assert.equal(applyToken.mode, 'replace');
  assert.equal(controller.isApplying(), true);

  let appliedAfterResume = false;
  const queuedReplace = serialize(() => {
    if (!controller.isCurrentApply(applyToken)) return;
    appliedAfterResume = true;
    controller.finishApply(applyToken, true);
  });

  // Page enters bfcache (pagehide persisted): queued Replace is invalidated, dialog resets, pending file remains.
  const suspended = controller.suspendActiveApply();
  assert.equal(suspended.mode, 'replace');
  assert.equal(controller.isApplying(), false);
  assert.equal(controller.isCurrentApply(applyToken), false);

  releaseBlocker();
  await blockerDone;
  await queuedReplace;
  assert.equal(appliedAfterResume, false);

  // User must confirm again after pageshow restore; the second confirmation runs cleanly.
  const reconfirmedToken = controller.beginApply('replace');
  assert.equal(reconfirmedToken.pending.fileName, 'second.json');
  assert.equal(controller.isCurrentApply(reconfirmedToken), true);
  controller.finishApply(reconfirmedToken, true);

  // Suspending with an in-flight selection also invalidates that stale selection while keeping ready files.
  const readySelection = controller.beginSelection();
  assert.equal(controller.setReady(readySelection, { fileName: 'kept.json', parsed: { history: [] } }), true);
  assert.equal(controller.suspendActiveApply(), null);
  const reconfirmed = controller.beginApply('add');
  assert.equal(reconfirmed.pending.fileName, 'kept.json');
  controller.cancel();
  const staleSelection = controller.beginSelection();
  assert.equal(controller.suspendActiveApply(), null);
  assert.equal(controller.isCurrentSelection(staleSelection), false);
});

test('exportEntriesToPayload serializes native Blob attachments and resolveArchiveBody / resolveSearchTabSnapshot respect incomplete guards', async () => {
  const now = 100 * DAY_MS;
  const binBytes = new Uint8Array([1, 2, 3]);
  const storedBlob = new Blob([binBytes], { type: 'application/octet-stream' });
  const storedAttachment = {
    name: 'preview.bin',
    type: 'application/octet-stream',
    last_modified: 1000,
    blob: storedBlob,
    blob_id: 'blob-1',
  };

  // 1. exportEntriesToPayload encodes native Blob attachments in history and archive to data URLs.
  const exported = await exportEntriesToPayload({
    includeHistory: true,
    includeArchive: true,
    storedHistory: [{
      id: 0,
      uuid: UUID_BIN_TAB,
      history_id: UUID_BIN_TAB,
      closed_at: now,
      json_body: '',
      attachment: storedAttachment,
      request: sampleSavedRequest({ body_format: 'binary' }),
    }],
    archived: [{
      id: UUID_ARCH_BIN,
      archived_at: '2026-12-01T00:00:00Z',
      request: sampleArchivedRequest({ body_format: 'binary', body: storedAttachment }),
    }],
    now,
  });
  assert.equal(exported.history[0].attachment.data, 'data:application/octet-stream;base64,AQID');
  assert.equal(exported.history[0].attachment.blob, undefined);
  assert.equal(exported.history[0].attachment.blob_id, undefined);
  assert.equal(exported.archive[0].request.body.data, 'data:application/octet-stream;base64,AQID');

  // 2. Preview-mode binary tab encodes on demand in resolveSearchTabSnapshot & resolveArchiveBody.
  const docsHealthy = {
    hasRestoredIncompleteBody: () => false,
    hasPendingRequestRead: () => false,
    hasBinaryFile: () => true,
    ensureJsonBody: async body => body,
    ensureAttachment: async () => storedAttachment,
  };
  const previewResult = await resolveSearchTabSnapshot(
    {
      id: 0,
      uuid: UUID_BIN_TAB,
      incomplete_body: true,
      json_body: '',
      attachment: undefined,
      request: sampleSavedRequest({ body_format: 'binary' }),
    },
    docsHealthy,
  );
  assert.equal(Object.hasOwn(previewResult, 'incomplete_body'), false);
  assert.equal(previewResult.attachment.blob.size, 3);
  assert.equal((await resolveArchiveBody({ body_format: 'binary' }, '', docsHealthy)).blob.size, 3);

  // 3. When binary encoding returns nothing while binaryFile is still set, search marks incomplete and archive rejects.
  const docsMissingBinary = {
    hasRestoredIncompleteBody: () => false,
    hasPendingRequestRead: () => false,
    hasBinaryFile: () => true,
    ensureJsonBody: async body => body,
    ensureAttachment: async () => undefined,
  };
  const missingSearch = await resolveSearchTabSnapshot(
    {
      id: 0,
      uuid: UUID_BIN_TAB,
      incomplete_body: true,
      json_body: '',
      request: sampleSavedRequest({ body_format: 'binary' }),
    },
    docsMissingBinary,
  );
  assert.equal(missingSearch.incomplete_body, true);
  await assert.rejects(
    resolveArchiveBody({ body_format: 'binary' }, '', docsMissingBinary),
    /has not finished saving its body or attachment/,
  );

  // 4. Reloaded incomplete tab stays blocked even when hasBinaryFile is false (until user replaces/clears body).
  const docsRestoredIncomplete = {
    hasRestoredIncompleteBody: () => true,
    hasPendingRequestRead: () => false,
    hasBinaryFile: () => false,
    ensureJsonBody: async body => body,
    ensureAttachment: async () => undefined,
  };
  const reloadedSearch = await resolveSearchTabSnapshot(
    {
      id: 0,
      uuid: UUID_BIN_TAB,
      incomplete_body: true,
      json_body: '',
      request: sampleSavedRequest({ body_format: 'binary' }),
    },
    docsRestoredIncomplete,
  );
  assert.equal(reloadedSearch.incomplete_body, true);
  await assert.rejects(
    resolveArchiveBody({ body_format: 'binary' }, '', docsRestoredIncomplete),
    /has not finished saving its body or attachment/,
  );
});

test('resolveSearchTabSnapshot keeps unrelated incomplete tabs from aborting search while blocking export of matching incomplete sent open tabs', async () => {
  const healthyAttachment = {
    name: 'healthy.bin',
    type: 'application/octet-stream',
    last_modified: 1000,
    blob: new Blob([new Uint8Array([1, 2, 3])], { type: 'application/octet-stream' }),
  };

  const healthyOpen = await resolveSearchTabSnapshot(
    {
      id: 0,
      uuid: UUID_RUN,
      incomplete_body: true,
      json_body: '',
      attachment: undefined,
      request: sampleSavedRequest({ name: 'Healthy Binary', body_format: 'binary', last_run_at: { epoch_ms: 1000, utc_offset_minutes: 0 } }),
    },
    {
      hasRestoredIncompleteBody: () => false,
      hasPendingRequestRead: () => false,
      hasBinaryFile: () => true,
      ensureJsonBody: async body => body,
      ensureAttachment: async () => healthyAttachment,
    },
  );
  assert.equal(Object.hasOwn(healthyOpen, 'incomplete_body'), false);
  assert.equal(healthyOpen.attachment.blob.size, 3);

  // Unrelated incomplete open tabs resolve without throwing so search can still match other requests.
  const unrelatedRestoredIncomplete = await resolveSearchTabSnapshot(
    {
      id: 1,
      uuid: UUID_BIN_TAB,
      json_body: '',
      request: sampleSavedRequest({ name: 'Broken Reload', body_format: 'binary', last_run_at: { epoch_ms: 1000, utc_offset_minutes: 0 } }),
    },
    {
      hasRestoredIncompleteBody: () => true,
      hasPendingRequestRead: () => false,
      hasBinaryFile: () => false,
      ensureJsonBody: async body => body,
      ensureAttachment: async () => {
        throw new Error('Should not abort search');
      },
    },
  );
  assert.equal(unrelatedRestoredIncomplete.incomplete_body, true);

  const unrelatedFailedRead = await resolveSearchTabSnapshot(
    {
      id: 2,
      uuid: UUID_NEW_HIST,
      json_body: '{"stale":true}',
      request: sampleSavedRequest({ name: 'Broken File Read' }),
    },
    {
      hasRestoredIncompleteBody: () => false,
      hasPendingRequestRead: () => false,
      hasBinaryFile: () => false,
      ensureJsonBody: async () => {
        throw new Error('File read aborted');
      },
      ensureAttachment: async () => undefined,
    },
  );
  assert.equal(unrelatedFailedRead.incomplete_body, true);

  // Sent open tabs map into history for search export; unsent open tabs stay excluded.
  const snapshot = {
    openTabs: [
      { rowIds: ['open:0', 'history:0'], item: healthyOpen },
      { rowIds: ['open:1', 'history:1'], item: unrelatedRestoredIncomplete },
      { rowIds: ['open:2', 'history:2'], item: { id: 2, uuid: UUID_OPEN_UNSAVED, json_body: '{"unsent":true}' } },
    ],
    history: [
      { rowIds: ['open:0', 'history:0'], item: healthyOpen },
      { rowIds: ['open:1', 'history:1'], item: unrelatedRestoredIncomplete },
    ],
    archive: [],
    failedCloseErrors: new Map(),
    tagColors: '',
  };
  const cleanExport = selectSearchSnapshotForExport(snapshot, ['open:0']);
  assert.deepEqual(cleanExport.history.map(tab => tab.uuid), [UUID_RUN]);

  // Exporting only an unsent open tab rejects.
  assert.throws(
    () => selectSearchSnapshotForExport(snapshot, ['open:2']),
    /Only saved history and archived requests can be exported/,
  );

  // Exporting search results that include an incomplete sent open tab fails cleanly.
  assert.throws(
    () => selectSearchSnapshotForExport(snapshot, ['open:0', 'open:1']),
    /has not finished saving its body or attachment/,
  );
});

test('ensurePendingJsonBody propagates failed JSON file reads to archive, search, and close-to-history', async () => {
  // 1. In-flight failing file read propagates through ensurePendingJsonBody / resolveArchiveBody and flags search incomplete.
  let pendingRead;
  let storedBody = '{"stale":"draft"}';
  const readError = new Error('Could not read selected file');
  const failingPromise = Promise.reject(readError);
  failingPromise.catch(() => {});
  pendingRead = failingPromise.finally(() => {
    pendingRead = undefined;
  });

  const documents = {
    hasRestoredIncompleteBody: () => false,
    hasPendingRequestRead: () => Boolean(pendingRead),
    hasBinaryFile: () => false,
    ensureJsonBody: editorBody => ensurePendingJsonBody(() => pendingRead, () => storedBody ?? editorBody),
    ensureAttachment: async () => undefined,
  };

  await assert.rejects(
    resolveArchiveBody(
      { body_format: 'json' },
      storedBody,
      documents,
    ),
    /Could not read selected file/,
  );

  // Re-arm a fresh in-flight failing read for search snapshot resolution: search keeps working but flags incomplete.
  let searchPendingRead;
  const searchFail = Promise.reject(new Error('Disk read failed'));
  searchFail.catch(() => {});
  searchPendingRead = searchFail.finally(() => {
    searchPendingRead = undefined;
  });
  const searchResult = await resolveSearchTabSnapshot(
    { id: 0, uuid: UUID_OPEN_UNSAVED, json_body: storedBody, request: sampleSavedRequest() },
    {
      ...documents,
      hasPendingRequestRead: () => Boolean(searchPendingRead),
      ensureJsonBody: editorBody => ensurePendingJsonBody(() => searchPendingRead, () => storedBody ?? editorBody),
    },
  );
  assert.equal(searchResult.incomplete_body, true);

  // 2. When file read fails while closeTab is waiting on lock, failedCloseReadError still surfaces cleanly.
  let closedPendingRead = null;
  let failedCloseError = new Error('Aborted on tab close');
  await assert.rejects(
    ensurePendingJsonBody(() => closedPendingRead, () => storedBody, () => failedCloseError),
    /Aborted on tab close/,
  );

  // 3. Succeeding file read updates the body and resolves with the loaded JSON.
  let okPendingRead = Promise.resolve('{"fresh":true}').then(text => {
    storedBody = text;
    okPendingRead = undefined;
    return text;
  });
  const loaded = await ensurePendingJsonBody(() => okPendingRead, () => storedBody);
  assert.equal(loaded, '{"fresh":true}');
});

test('resolveArchiveBody rejects incomplete restored tabs and pending failed reads while archiving valid bodies', async () => {
  // 1. Reopened incomplete binary request cannot be archived with missing attachment.
  await assert.rejects(
    resolveArchiveBody(
      { body_format: 'binary' },
      '',
      {
        hasRestoredIncompleteBody: () => true,
        hasPendingRequestRead: () => false,
        hasBinaryFile: () => false,
      },
    ),
    new RegExp(INCOMPLETE_BODY_HISTORY_ERROR.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')),
  );

  // 2. Pending JSON file read rejection rejects archiving instead of storing stale draft.
  let pendingRead = Promise.reject(new Error('Read failure during archive'));
  pendingRead.catch(() => {});
  await assert.rejects(
    resolveArchiveBody(
      { body_format: 'json' },
      '{"stale":true}',
      {
        hasRestoredIncompleteBody: () => false,
        hasPendingRequestRead: () => true,
        ensureJsonBody: editorBody => ensurePendingJsonBody(() => pendingRead, () => editorBody),
      },
    ),
    /Read failure during archive/,
  );

  // 3. Complete JSON, binary attachment, and valid empty non-incomplete binary tabs archive properly.
  const archivedJson = await resolveArchiveBody(
    { body_format: 'json' },
    '',
    {
      hasRestoredIncompleteBody: () => false,
      hasPendingRequestRead: () => false,
      readJsonBody: async () => '{"complete":1}',
    },
  );
  assert.equal(archivedJson, '{"complete":1}');

  const attachment = { name: 'payload.bin', type: 'application/octet-stream', last_modified: 1000, data: 'data:;base64,AQID' };
  const archivedBin = await resolveArchiveBody(
    { body_format: 'binary' },
    '',
    {
      hasRestoredIncompleteBody: () => false,
      hasBinaryFile: () => true,
      ensureAttachment: async () => attachment,
    },
  );
  assert.deepEqual(archivedBin, attachment);

  const validEmptyBin = await resolveArchiveBody(
    { body_format: 'binary' },
    '',
    {
      hasRestoredIncompleteBody: () => false,
      hasBinaryFile: () => false,
    },
  );
  assert.equal(validEmptyBin, '');
});

test('prepareClosedHistoryForSearch surfaces local failed closes with close_failed while hiding in-flight provisional rows and keeping export blocked', () => {
  const normalRow = {
    id: 0,
    uuid: UUID_CLOSED,
    history_id: UUID_CLOSED,
    closed_at: 1000,
    request: sampleSavedRequest({ name: 'Complete' }),
    json_body: '{}',
  };
  const inFlightRow = {
    id: 1,
    uuid: UUID_KEPT_RETENTION,
    history_id: UUID_KEPT_RETENTION,
    close_token: 'tok-live',
    closed_at: 2000,
    request: sampleSavedRequest({ name: 'In Flight' }),
    json_body: '',
  };
  const failedRow = {
    id: 2,
    uuid: UUID_BIN_TAB,
    history_id: UUID_BIN_TAB,
    close_token: 'tok-failed',
    closed_at: 3000,
    request: sampleSavedRequest({ name: 'Failed Close', body_format: 'binary' }),
    json_body: '',
  };
  const failedMap = new Map([
    [UUID_BIN_TAB, { closeToken: 'tok-failed', message: 'Quota exceeded during close' }],
  ]);

  const prepared = prepareClosedHistoryForSearch([normalRow, inFlightRow, failedRow], failedMap);
  assert.deepEqual(prepared.map(row => row.uuid), [UUID_CLOSED, UUID_BIN_TAB]);
  assert.equal(prepared[0].close_failed, undefined);
  assert.equal(prepared[1].close_token, 'tok-failed');
  assert.equal(prepared[1].close_failed, true);

  assert.throws(
    () => selectSearchSnapshotForExport({
      openTabs: [],
      history: [{ rowIds: [`history:${UUID_BIN_TAB}`], item: prepared[1] }],
      archive: [],
      failedCloseErrors: new Map([[`history:${UUID_BIN_TAB}`, 'Quota exceeded during close']]),
      tagColors: '',
    }),
    /Quota exceeded during close/,
  );
});

test('starting open-tab snapshot resolution before awaiting pendingCloseUpdates catches a file read that rejects during the wait', async () => {
  let rejectPendingClose;
  let resolvePendingClose;
  const pendingClose = new Promise((resolve, reject) => {
    resolvePendingClose = resolve;
    rejectPendingClose = reject;
  });
  let rejectFileRead;
  const fileRead = new Promise((_, reject) => {
    rejectFileRead = reject;
  });
  let pendingRead = fileRead.catch(error => {
    pendingRead = undefined;
    throw error;
  });
  pendingRead.catch(() => {});

  const documents = {
    hasRestoredIncompleteBody: () => false,
    hasPendingRequestRead: () => Boolean(pendingRead),
    hasBinaryFile: () => false,
    ensureJsonBody: editorBody => ensurePendingJsonBody(() => pendingRead, () => editorBody),
    ensureAttachment: async () => undefined,
  };

  // Start open-tab snapshot resolution synchronously BEFORE awaiting pendingClose.
  const ensureJsonPromise = documents.ensureJsonBody('{"stale":true}');
  ensureJsonPromise.catch(() => {});
  const searchSnapshotPromise = resolveSearchTabSnapshot(
    { id: 0, uuid: UUID_OPEN_UNSAVED, json_body: '{"stale":true}', request: sampleSavedRequest() },
    documents,
  );

  // File read fails while pendingClose is still running (clearing pendingRead before await pendingClose completes).
  rejectFileRead(new Error('File permission revoked'));
  await new Promise(resolve => queueMicrotask(resolve));
  assert.equal(documents.hasPendingRequestRead(), false);

  resolvePendingClose();
  await pendingClose;

  await assert.rejects(ensureJsonPromise, /File permission revoked/);
  const searchSnapshot = await searchSnapshotPromise;
  assert.equal(searchSnapshot.incomplete_body, true);
  void rejectPendingClose;
});

test('createIncompleteBodyTracker keeps incomplete guard across async Revert failure and clears only on install', async () => {
  let clearedCount = 0;
  const tracker = createIncompleteBodyTracker(() => {
    clearedCount += 1;
  });
  tracker.markIncomplete();
  assert.equal(tracker.isIncomplete(), true);

  // Revert begins an async load: incomplete guard stays active while load is in flight and survives worker failure.
  tracker.beginLoad({ clearIncomplete: true });
  assert.equal(tracker.isIncomplete(), true);
  tracker.failLoad();
  assert.equal(tracker.isIncomplete(), true);
  assert.equal(clearedCount, 0);

  const docs = {
    hasRestoredIncompleteBody: () => tracker.isIncomplete(),
    hasPendingRequestRead: () => false,
    hasBinaryFile: () => false,
    ensureJsonBody: async body => body,
    readJsonBody: async () => '{"stale":true}',
    ensureAttachment: async () => undefined,
  };
  const searchDuringFail = await resolveSearchTabSnapshot(
    { id: 0, uuid: UUID_CLOSED, json_body: '{"stale":true}', request: sampleSavedRequest() },
    docs,
  );
  assert.equal(searchDuringFail.incomplete_body, true);
  await assert.rejects(
    resolveArchiveBody({ body_format: 'json' }, '', docs),
    /has not finished saving its body or attachment/,
  );

  // If worker skips install (returns false), guard also stays active.
  tracker.beginLoad({ clearIncomplete: true });
  tracker.finishLoad(false);
  assert.equal(tracker.isIncomplete(), true);
  assert.equal(clearedCount, 0);

  // Restore loads (clearIncomplete: false) preserve incomplete guard even when installed.
  tracker.beginLoad({ clearIncomplete: false });
  tracker.finishLoad(true);
  assert.equal(tracker.isIncomplete(), true);
  assert.equal(clearedCount, 0);

  // Succeeding replacement load (clearIncomplete: true) clears the guard and notifies once.
  tracker.beginLoad({ clearIncomplete: true });
  tracker.finishLoad(true);
  assert.equal(tracker.isIncomplete(), false);
  assert.equal(clearedCount, 1);
});

test('createIncompleteBodyTracker keeps restored incomplete guard across Revert until original body is replaced or repaired', async () => {
  let changeCount = 0;
  const tracker = createIncompleteBodyTracker(() => {
    changeCount += 1;
  });
  tracker.markIncomplete();
  assert.equal(tracker.isIncomplete(), true);
  assert.equal(tracker.isOriginalIncomplete(), true);

  const docs = {
    hasRestoredIncompleteBody: () => tracker.isIncomplete(),
    hasPendingRequestRead: () => false,
    hasBinaryFile: () => false,
    ensureJsonBody: async body => body,
    readJsonBody: async () => '{"stale":true}',
    ensureAttachment: async () => undefined,
  };

  // Reverting to the restored incomplete originalRequestBody keeps the incomplete guard active.
  tracker.beginLoad({ revert: true });
  tracker.finishLoad(true);
  assert.equal(tracker.isIncomplete(), true);
  assert.equal(tracker.isOriginalIncomplete(), true);
  assert.equal(changeCount, 0);
  const revertSearch1 = await resolveSearchTabSnapshot(
    { id: 0, uuid: UUID_CLOSED, json_body: '{"stale":true}', request: sampleSavedRequest() },
    docs,
  );
  assert.equal(revertSearch1.incomplete_body, true);
  await assert.rejects(
    resolveArchiveBody({ body_format: 'json' }, '', docs),
    /has not finished saving its body or attachment/,
  );

  // User edits make the live buffer complete, while originalIncomplete remembers the baseline is still incomplete.
  tracker.clear(true);
  assert.equal(tracker.isIncomplete(), false);
  assert.equal(tracker.isOriginalIncomplete(), true);
  assert.equal(changeCount, 1);

  // If an async Revert fails after editing, the edited complete buffer stays intact.
  tracker.beginLoad({ revert: true });
  tracker.failLoad();
  assert.equal(tracker.isIncomplete(), false);
  assert.equal(tracker.isOriginalIncomplete(), true);
  assert.equal(changeCount, 3);

  // If Revert succeeds back to the incomplete originalRequestBody, the incomplete guard is restored and re-blocks archive/search.
  tracker.beginLoad({ revert: true });
  tracker.finishLoad(true);
  assert.equal(tracker.isIncomplete(), true);
  assert.equal(tracker.isOriginalIncomplete(), true);
  assert.equal(changeCount, 4);
  const revertSearch2 = await resolveSearchTabSnapshot(
    { id: 0, uuid: UUID_CLOSED, json_body: '{"stale":true}', request: sampleSavedRequest() },
    docs,
  );
  assert.equal(revertSearch2.incomplete_body, true);
  await assert.rejects(
    resolveArchiveBody({ body_format: 'json' }, '', docs),
    /has not finished saving its body or attachment/,
  );

  // Replacing the original body via Open File (clearIncomplete: true) clears both incomplete and originalIncomplete.
  tracker.beginLoad({ clearIncomplete: true });
  tracker.finishLoad(true);
  assert.equal(tracker.isIncomplete(), false);
  assert.equal(tracker.isOriginalIncomplete(), false);
  assert.equal(changeCount, 5);
  tracker.beginLoad({ revert: true });
  tracker.finishLoad(true);
  assert.equal(tracker.isIncomplete(), false);

  // Repairing or clearing a binary attachment clears only the binary guard while preserving Revert safety for complete JSON.
  tracker.markIncomplete({ binary: true });
  tracker.clearBinary(false);
  assert.equal(tracker.isIncomplete(), false);
  assert.equal(tracker.isOriginalIncomplete(), false);
  tracker.beginLoad({ revert: true });
  tracker.finishLoad(true);
  assert.equal(tracker.isIncomplete(), false);
});

test('in-flight Revert immediately restores JSON incomplete guard for export, search, archive, and close, and rolls back on failure', async () => {
  let changeCount = 0;
  const tracker = createIncompleteBodyTracker(() => {
    changeCount += 1;
  });
  tracker.markIncomplete({ json: true });
  tracker.clearJson(true);
  assert.equal(tracker.isIncomplete('json'), false);
  assert.equal(tracker.isIncomplete(), false);
  assert.equal(changeCount, 1);

  const docs = {
    hasRestoredIncompleteBody: format => tracker.isIncomplete(format),
    hasPendingRequestRead: () => false,
    hasBinaryFile: () => false,
    ensureJsonBody: async body => body,
    readJsonBody: async () => '{"edited":true}',
    ensureAttachment: async () => undefined,
  };

  // Starting Revert exposes the incomplete original via pendingRequestBody; tracker immediately guards search/archive.
  tracker.beginLoad({ revert: true });
  assert.equal(tracker.isIncomplete('json'), true);
  assert.equal(tracker.isIncomplete(), true);
  assert.deepEqual(tracker.parts(), { json: true, binary: false });
  assert.equal(changeCount, 2);
  await assert.rejects(
    resolveArchiveBody({ body_format: 'json' }, '', docs),
    /has not finished saving its body or attachment/,
  );
  const inFlightSearch = await resolveSearchTabSnapshot(
    { id: 0, uuid: UUID_CLOSED, json_body: '{"stale":true}', request: sampleSavedRequest() },
    docs,
  );
  assert.equal(inFlightSearch.incomplete_body, true);

  // Worker failure during Revert rolls back to the edited complete state without trapping the user.
  tracker.failLoad();
  assert.equal(tracker.isIncomplete('json'), false);
  assert.equal(tracker.isIncomplete(), false);
  assert.equal(changeCount, 3);

  // Skipped install during Revert also rolls back cleanly.
  tracker.beginLoad({ revert: true });
  assert.equal(tracker.isIncomplete('json'), true);
  assert.equal(changeCount, 4);
  tracker.finishLoad(false);
  assert.equal(tracker.isIncomplete('json'), false);
  assert.equal(changeCount, 5);

  // Successful install keeps JSON incomplete both during and after Revert completes.
  tracker.beginLoad({ revert: true });
  assert.equal(tracker.isIncomplete('json'), true);
  assert.equal(changeCount, 6);
  tracker.finishLoad(true);
  assert.equal(tracker.isIncomplete('json'), true);
  assert.equal(changeCount, 6);
});

test('per-part incomplete tracking prevents JSON edits from clearing missing binary attachments and vice versa', async () => {
  const tracker = createIncompleteBodyTracker();
  const docs = {
    hasRestoredIncompleteBody: format => tracker.isIncomplete(format),
    hasPendingRequestRead: () => false,
    hasBinaryFile: () => false,
    ensureJsonBody: async body => body,
    readJsonBody: async () => '{"edited":true}',
    ensureAttachment: async () => undefined,
  };

  // Scenario A: Missing binary attachment must stay blocked across JSON edits, conversions, and replacement JSON loads.
  tracker.markIncomplete({ binary: true });
  tracker.clearJson(true);
  tracker.clear(true);
  tracker.beginLoad({ clearIncomplete: true });
  tracker.finishLoad(true);
  assert.equal(tracker.isIncomplete('binary'), true);
  assert.equal(tracker.isIncomplete('json'), false);

  await assert.rejects(
    resolveArchiveBody({ body_format: 'binary' }, '', docs),
    /has not finished saving its body or attachment/,
  );
  const binSearch = await resolveSearchTabSnapshot(
    { id: 0, uuid: UUID_BIN_TAB, json_body: '{"edited":true}', request: sampleSavedRequest({ body_format: 'binary' }) },
    docs,
  );
  assert.equal(binSearch.incomplete_body, true);

  // Archiving/searching while switched to JSON succeeds; switching back to Binary still blocks until repaired.
  const switchedJson = await resolveSearchTabSnapshot(
    { id: 0, uuid: UUID_BIN_TAB, json_body: '{"edited":true}', incomplete_parts: ['binary'], request: sampleSavedRequest({ body_format: 'json' }) },
    docs,
  );
  assert.equal(switchedJson.json_body, '{"edited":true}');
  assert.equal(switchedJson.incomplete_body, undefined);
  assert.equal(Object.hasOwn(switchedJson, 'incomplete_parts'), false);
  assert.equal(await resolveArchiveBody({ body_format: 'json' }, '', docs), '{"edited":true}');
  assert.equal(
    (await resolveSearchTabSnapshot(
      { id: 0, uuid: UUID_BIN_TAB, json_body: '{"edited":true}', request: sampleSavedRequest({ body_format: 'binary' }) },
      docs,
    )).incomplete_body,
    true,
  );
  await assert.rejects(
    resolveArchiveBody({ body_format: 'binary' }, '', docs),
    /has not finished saving its body or attachment/,
  );

  // Replacing or clearing the binary attachment clears only the binary guard.
  tracker.clearBinary(false);
  const repairedBin = await resolveSearchTabSnapshot(
    { id: 0, uuid: UUID_BIN_TAB, json_body: '', request: sampleSavedRequest({ body_format: 'binary' }) },
    docs,
  );
  assert.equal(repairedBin.attachment, undefined);
  assert.equal(repairedBin.incomplete_body, undefined);
  assert.equal(await resolveArchiveBody({ body_format: 'binary' }, '', docs), '');

  // Scenario B: Incomplete JSON must stay blocked across binary set/clear and avoid leaking stale json_body on format switch.
  tracker.markIncomplete({ json: true });
  tracker.clearBinary(false);
  assert.equal(tracker.isIncomplete('json'), true);
  await assert.rejects(
    resolveArchiveBody({ body_format: 'json' }, '', docs),
    /has not finished saving its body or attachment/,
  );
  assert.equal(
    (await resolveSearchTabSnapshot(
      { id: 0, uuid: UUID_CLOSED, json_body: '{"stale":true}', request: sampleSavedRequest({ body_format: 'json' }) },
      docs,
    )).incomplete_body,
    true,
  );
  const switchedText = await resolveSearchTabSnapshot(
    { id: 0, uuid: UUID_CLOSED, json_body: '{"stale":true}', request: sampleSavedRequest({ body_format: 'text' }) },
    docs,
  );
  assert.equal(switchedText.json_body, '');
  assert.equal(switchedText.incomplete_body, undefined);
  await assert.rejects(
    resolveArchiveBody({ body_format: 'json' }, '', docs),
    /has not finished saving its body or attachment/,
  );
  assert.equal(
    (await resolveSearchTabSnapshot(
      { id: 0, uuid: UUID_CLOSED, json_body: '{"stale":true}', request: sampleSavedRequest({ body_format: 'json' }) },
      docs,
    )).incomplete_body,
    true,
  );
});

test('classifyHistoryReopen allows reopening confirmed failed closes as incomplete while blocking genuinely pending closes', () => {
  const failedMap = new Map([
    [UUID_BIN_TAB, { closeToken: 'tok-failed', message: 'Quota exceeded during close' }],
  ]);

  assert.throws(
    () => classifyHistoryReopen({
      id: 0,
      uuid: UUID_CLOSED,
      history_id: UUID_CLOSED,
      close_token: 'tok-live',
    }, failedMap),
    /still finishing saving/,
  );

  assert.throws(
    () => classifyHistoryReopen({
      id: 1,
      uuid: UUID_BIN_TAB,
      history_id: UUID_BIN_TAB,
      close_token: 'tok-newer-live',
    }, failedMap),
    /still finishing saving/,
  );

  assert.deepEqual(
    classifyHistoryReopen({
      id: 1,
      uuid: UUID_BIN_TAB,
      history_id: UUID_BIN_TAB,
      close_token: 'tok-failed',
    }, failedMap),
    { isFailedClose: true, hadIncompleteBody: true },
  );

  assert.deepEqual(
    classifyHistoryReopen({
      id: 2,
      uuid: UUID_NEW_HIST,
      history_id: UUID_NEW_HIST,
    }, failedMap),
    { isFailedClose: false, hadIncompleteBody: false },
  );
});

test('failed Revert during pending attachment encoding does not leak stale incomplete JSON into export or search', async () => {
  const validAttachment = {
    name: 'upload.bin',
    type: 'application/octet-stream',
    last_modified: 1000,
    data: 'data:;base64,AQID',
  };
  const tracker = createIncompleteBodyTracker();
  tracker.markIncomplete({ json: true });
  tracker.clearJson(true);

  // Start Revert (exposes stale incomplete original via pendingRequestBody) while editor worker is delayed.
  let pendingRequestBody = '{"stale":true}';
  let resolveAttachment;
  const attachmentPromise = new Promise(resolve => {
    resolveAttachment = resolve;
  });
  tracker.beginLoad({ revert: true });

  const docs = {
    hasRestoredIncompleteBody: format => tracker.isIncomplete(format),
    hasPendingRequestRead: () => false,
    hasBinaryFile: () => true,
    ensureJsonBody: async editorBody => ensurePendingJsonBody(() => undefined, () => pendingRequestBody ?? editorBody),
    ensureJsonBodySnapshot: async editorBody => ensurePendingJsonBodySnapshot(
      () => undefined,
      () => pendingRequestBody ?? editorBody,
      () => tracker.isIncomplete('json'),
    ),
    ensureAttachment: () => attachmentPromise,
  };

  const filledTab = () => ({
    id: 0,
    uuid: UUID_BIN_TAB,
    json_body: pendingRequestBody ?? '{"repaired":true}',
    incomplete_parts: tracker.parts().json ? ['json'] : undefined,
    request: sampleSavedRequest({ body_format: 'binary' }),
  });

  // Start search resolvers while Revert is in flight and attachment encoding is pending.
  const searchPromise = resolveSearchTabSnapshot(filledTab(), docs);
  // Also exercise fallback mocks that expose only ensureJsonBody + hasRestoredIncompleteBody.
  const fallbackDocs = {
    ...docs,
    ensureJsonBodySnapshot: undefined,
  };
  const fallbackSearchPromise = resolveSearchTabSnapshot(filledTab(), fallbackDocs);

  // Revert fails and restores repaired complete JSON state before attachment encoding finishes.
  pendingRequestBody = undefined;
  tracker.failLoad();
  assert.equal(tracker.isIncomplete('json'), false);

  resolveAttachment(validAttachment);
  const [searched, fallbackSearched] = await Promise.all([
    searchPromise,
    fallbackSearchPromise,
  ]);

  for (const snapshot of [searched, fallbackSearched]) {
    assert.equal(snapshot.json_body, '');
    assert.deepEqual(snapshot.attachment, validAttachment);
    assert.equal(snapshot.incomplete_body, undefined);
    assert.equal(snapshot.incomplete_parts, undefined);
  }
});

test('resolvePendingClosePatch commits completed JSON body even when binary attachment encoding fails, and vice versa', async () => {
  const policy = { mode: 'entries', entries: 20 };
  const validAttachment = {
    name: 'upload.bin',
    type: 'application/octet-stream',
    last_modified: 1000,
    blob: new Blob([new Uint8Array([1, 2, 3])], { type: 'application/octet-stream' }),
    blob_id: 'bin-valid',
  };

  // Case 1: JSON read succeeds while Binary encoding rejects -> JSON patch commits and only 'binary' remains incomplete.
  const { db: localJson } = makeDb();
  const uuidJson = '00000000-0000-4000-8000-000000000201';
  await closeSharedHistoryTab(localJson, {
    id: 0,
    uuid: uuidJson,
    history_id: uuidJson,
    close_token: 'tok-json-wins',
    incomplete_parts: ['json', 'binary'],
    closed_at: 1000,
    json_body: '{"old":true}',
    request: { method: 'POST', url: 'https://api.example/partial', body_format: 'json', headers: { rows: [] } },
  }, 'win-a', policy);

  const jsonWinOutcome = await resolvePendingClosePatch({
    needsJson: true,
    needsBinary: true,
    restoredParts: { json: false, binary: false },
    fallbackJsonBody: '{"old":true}',
    ensureJsonBody: async () => '{"fresh":"json-body"}',
    ensureAttachment: async () => {
      throw new Error('Binary file vanished');
    },
  });
  assert.deepEqual(jsonWinOutcome.patch, { json_body: '{"fresh":"json-body"}' });
  assert.deepEqual(jsonWinOutcome.remainingParts, ['binary']);
  assert.equal(jsonWinOutcome.jsonFailed, false);
  assert.equal(jsonWinOutcome.binaryFailed, true);
  assert.equal(jsonWinOutcome.errors.length, 1);

  const patchedJson = await patchSharedHistoryEntryWithRevision(
    localJson,
    uuidJson,
    jsonWinOutcome.patch,
    'tok-json-wins',
    null,
    jsonWinOutcome.remainingParts,
  );
  assert.equal(patchedJson.patched, true);
  const storedJson = (await readSharedHistory(localJson))[0];
  assert.equal(storedJson.json_body, '{"fresh":"json-body"}');
  assert.equal(storedJson.close_token, undefined);
  assert.equal(storedJson.incomplete_close, undefined);
  assert.deepEqual(storedJson.incomplete_parts, ['binary']);
  assert.equal(findAffectedCloseFailure([storedJson]), null);
  assert.deepEqual(
    searchRequests(
      { name: null, url: null, headers: [], body: { kind: 'any', conditions: [{ mode: 'contains', value: 'fresh', case_sensitive: false }] } },
      [],
      [storedJson],
      [],
    ).map(item => item.id),
    [`history:${uuidJson}`],
  );

  // Case 2: JSON read fails while Binary encoding succeeds -> attachment commits and only 'json' remains incomplete.
  const { db: localBin } = makeDb();
  const uuidBin = '00000000-0000-4000-8000-000000000202';
  await closeSharedHistoryTab(localBin, {
    id: 1,
    uuid: uuidBin,
    history_id: uuidBin,
    close_token: 'tok-bin-wins',
    incomplete_parts: ['json', 'binary'],
    closed_at: 1001,
    json_body: '',
    request: { method: 'POST', url: 'https://api.example/partial-bin', body_format: 'binary', headers: { rows: [] } },
  }, 'win-a', policy);

  const binWinOutcome = await resolvePendingClosePatch({
    needsJson: true,
    needsBinary: true,
    restoredParts: { json: false, binary: false },
    fallbackJsonBody: '',
    ensureJsonBody: async () => {
      throw new Error('JSON file permission revoked');
    },
    ensureAttachment: async () => validAttachment,
  });
  assert.deepEqual(binWinOutcome.patch, { attachment: validAttachment });
  assert.deepEqual(binWinOutcome.remainingParts, ['json']);
  assert.equal(binWinOutcome.jsonFailed, true);
  assert.equal(binWinOutcome.binaryFailed, false);

  const patchedBin = await patchSharedHistoryEntryWithRevision(
    localBin,
    uuidBin,
    binWinOutcome.patch,
    'tok-bin-wins',
    null,
    binWinOutcome.remainingParts,
  );
  assert.equal(patchedBin.patched, true);
  const storedBin = (await readSharedHistory(localBin))[0];
  assert.equal(storedBin.attachment.name, 'upload.bin');
  assert.equal(storedBin.attachment.blob.size, 3);
  assert.equal(storedBin.close_token, undefined);
  assert.equal(storedBin.incomplete_close, undefined);
  assert.deepEqual(storedBin.incomplete_parts, ['json']);
  assert.equal(findAffectedCloseFailure([storedBin]), null);

  // Case 3: ensureAttachment resolving undefined counts as binary failure.
  const undefinedBin = await resolvePendingClosePatch({
    needsJson: false,
    needsBinary: true,
    ensureAttachment: async () => undefined,
  });
  assert.equal(undefinedBin.binaryFailed, true);
  assert.deepEqual(undefinedBin.remainingParts, ['binary']);
  assert.equal(undefinedBin.errors.length, 1);
});

test('commitPendingClosePatchWithQuotaFallback prioritizes active Binary attachment over inactive JSON under tight quota, and falls back to the other part if needed', async () => {
  const policy = { mode: 'entries', entries: 20 };

  const attachment = {
    name: 'payload.bin',
    type: 'application/octet-stream',
    last_modified: 1000,
    blob: new Blob([new Uint8Array(400)], { type: 'application/octet-stream' }),
    blob_id: 'bin-small',
  };
  const largeAttachment = {
    name: 'large-payload.bin',
    type: 'application/octet-stream',
    last_modified: 1000,
    blob: new Blob([new Uint8Array(500)], { type: 'application/octet-stream' }),
    blob_id: 'bin-large',
  };
  const hugeAttachment = {
    name: 'huge-payload.bin',
    type: 'application/octet-stream',
    last_modified: 1000,
    blob: new Blob([new Uint8Array(800)], { type: 'application/octet-stream' }),
    blob_id: 'bin-huge',
  };
  const jsonBody = `{"inactive":"${'x'.repeat(420)}"}`;
  const staleJsonBody = `{"stale":"${'s'.repeat(900)}"}`;
  const smallJsonBody = '{"small":true}';
  const mediumJsonBody = `{"fresh":"${'y'.repeat(200)}"}`;

  const setupCase = async (
    bodyFormat,
    quotaOffset = 580,
    {
      uuid = bodyFormat === 'binary'
        ? '00000000-0000-4000-8000-000000000211'
        : '00000000-0000-4000-8000-000000000212',
      initialJsonBody = '',
      initialAttachment = undefined,
      initialIncompleteParts = ['json', 'binary'],
    } = {},
  ) => {
    const { idb, db } = makeDb();
    await closeSharedHistoryTab(db, {
      id: 0,
      uuid,
      history_id: uuid,
      close_token: 'tok-quota',
      incomplete_parts: initialIncompleteParts,
      closed_at: 1000,
      json_body: initialJsonBody,
      ...(initialAttachment !== undefined && { attachment: initialAttachment }),
      request: { method: 'POST', url: 'https://api.example/quota', body_format: bodyFormat, headers: { rows: [] } },
    }, 'win-a', policy);
    const baselineBytes = idb.getTotalBytes(DB_NAME);
    idb.setQuota(baselineBytes + quotaOffset);
    const commit = (nextPatch, nextRemaining) => patchSharedHistoryEntryWithRevision(
      db,
      uuid,
      nextPatch,
      'tok-quota',
      null,
      nextRemaining,
    );
    return { idb, db, commit };
  };

  // 1. Active format is binary -> keeps attachment, drops json_body, leaves row exportable in binary mode.
  const binCase = await setupCase('binary');
  const binResult = await commitPendingClosePatchWithQuotaFallback({
    patch: { json_body: jsonBody, attachment },
    remainingParts: [],
    bodyFormat: 'binary',
    commit: binCase.commit,
  });
  assert.equal(binResult.patched, true);
  const storedBin = (await readSharedHistory(binCase.db))[0];
  assert.equal(storedBin.attachment.blob.size, 400);
  assert.equal(storedBin.json_body, '');
  assert.equal(storedBin.incomplete_close, undefined);
  assert.deepEqual(storedBin.incomplete_parts, ['json']);
  assert.equal(findAffectedCloseFailure([storedBin]), null);

  // 2. Active format is json -> keeps json_body, drops attachment, leaves row exportable in json mode.
  const jsonCase = await setupCase('json');
  const jsonResult = await commitPendingClosePatchWithQuotaFallback({
    patch: { json_body: jsonBody, attachment },
    remainingParts: [],
    bodyFormat: 'json',
    commit: jsonCase.commit,
  });
  assert.equal(jsonResult.patched, true);
  const storedJson = (await readSharedHistory(jsonCase.db))[0];
  assert.equal(storedJson.json_body, jsonBody);
  assert.equal(storedJson.attachment, undefined);
  assert.equal(storedJson.incomplete_close, undefined);
  assert.deepEqual(storedJson.incomplete_parts, ['binary']);
  assert.equal(findAffectedCloseFailure([storedJson]), null);

  // 3. Active format is binary, but even attachment alone exceeds quota while smallJsonBody fits -> falls back to smallJsonBody.
  const fallbackCase = await setupCase('binary', 100);
  const fallbackResult = await commitPendingClosePatchWithQuotaFallback({
    patch: { json_body: smallJsonBody, attachment },
    remainingParts: [],
    bodyFormat: 'binary',
    commit: fallbackCase.commit,
  });
  assert.equal(fallbackResult.patched, true);
  const storedFallback = (await readSharedHistory(fallbackCase.db))[0];
  assert.equal(storedFallback.json_body, smallJsonBody);
  assert.equal(storedFallback.attachment, undefined);
  assert.equal(storedFallback.incomplete_close, true);
  assert.deepEqual(storedFallback.incomplete_parts, ['binary']);

  // 4. Provisional row has a large stale json_body + both replacement parts -> binary fallback clears stale json_body to fit attachment.
  const staleBinCase = await setupCase('binary', -150, {
    uuid: '00000000-0000-4000-8000-000000000213',
    initialJsonBody: staleJsonBody,
  });
  const staleBinResult = await commitPendingClosePatchWithQuotaFallback({
    patch: { json_body: jsonBody, attachment: largeAttachment },
    remainingParts: [],
    bodyFormat: 'binary',
    commit: staleBinCase.commit,
  });
  assert.equal(staleBinResult.patched, true);
  const storedStaleBin = (await readSharedHistory(staleBinCase.db))[0];
  assert.equal(storedStaleBin.attachment.blob.size, 500);
  assert.equal(storedStaleBin.json_body, '');
  assert.equal(storedStaleBin.incomplete_close, undefined);
  assert.deepEqual(storedStaleBin.incomplete_parts, ['json']);
  assert.equal(findAffectedCloseFailure([storedStaleBin]), null);

  // 5. Single-part binary patch on a provisional row with large stale json_body clears stale json_body so attachment fits.
  const singleBinCase = await setupCase('binary', -150, {
    uuid: '00000000-0000-4000-8000-000000000214',
    initialJsonBody: staleJsonBody,
    initialIncompleteParts: ['binary'],
  });
  const singleBinResult = await commitPendingClosePatchWithQuotaFallback({
    patch: { attachment: largeAttachment },
    remainingParts: ['json'],
    bodyFormat: 'binary',
    commit: singleBinCase.commit,
  });
  assert.equal(singleBinResult.patched, true);
  const storedSingleBin = (await readSharedHistory(singleBinCase.db))[0];
  assert.equal(storedSingleBin.attachment.blob.size, 500);
  assert.equal(storedSingleBin.json_body, '');
  assert.equal(storedSingleBin.incomplete_close, undefined);
  assert.deepEqual(storedSingleBin.incomplete_parts, ['json']);
  assert.equal(findAffectedCloseFailure([storedSingleBin]), null);

  // 6. Symmetric single-part json patch on a provisional row with a large stale attachment clears stale attachment so json_body fits.
  const singleJsonCase = await setupCase('json', -400, {
    uuid: '00000000-0000-4000-8000-000000000215',
    initialAttachment: hugeAttachment,
    initialIncompleteParts: ['json'],
  });
  const singleJsonResult = await commitPendingClosePatchWithQuotaFallback({
    patch: { json_body: mediumJsonBody },
    remainingParts: [],
    bodyFormat: 'json',
    commit: singleJsonCase.commit,
  });
  assert.equal(singleJsonResult.patched, true);
  const storedSingleJson = (await readSharedHistory(singleJsonCase.db))[0];
  assert.equal(storedSingleJson.json_body, mediumJsonBody);
  assert.equal(storedSingleJson.attachment, undefined);
  assert.equal(storedSingleJson.incomplete_close, undefined);
  assert.deepEqual(storedSingleJson.incomplete_parts, ['binary']);
  assert.equal(findAffectedCloseFailure([storedSingleJson]), null);
});

test('unreadable inactive attachment does not hide a matching JSON request in search or fail JSON export, and vice versa', async () => {
  const validAttachment = {
    name: 'upload.bin',
    type: 'application/octet-stream',
    last_modified: 1000,
    data: 'data:;base64,AQID',
  };

  // 1. Active JSON body with unreadable inactive binary attachment -> searchable and archivable with attachment omitted.
  const jsonTab = {
    id: 0,
    uuid: UUID_OPEN_UNSAVED,
    json_body: '{"msg":"needle"}',
    incomplete_body: true,
    incomplete_parts: ['binary'],
    request: sampleSavedRequest({ body_format: 'json' }),
  };
  const jsonDocsWithBadBinary = {
    hasRestoredIncompleteBody: format => format === 'binary',
    hasPendingRequestRead: () => false,
    hasBinaryFile: () => true,
    ensureJsonBody: async body => body,
    readJsonBody: async () => jsonTab.json_body,
    ensureAttachment: async () => {
      throw new Error('Binary permission revoked');
    },
  };
  const searchedJson = await resolveSearchTabSnapshot(jsonTab, jsonDocsWithBadBinary);
  assert.equal(searchedJson.incomplete_body, undefined);
  assert.equal(searchedJson.json_body, '{"msg":"needle"}');
  assert.equal(searchedJson.attachment, undefined);
  assert.deepEqual(
    searchRequests(
      { name: null, url: null, headers: [], body: { kind: 'any', conditions: [{ mode: 'contains', value: 'needle', case_sensitive: false }] } },
      [searchedJson],
      [],
      [],
    ).map(item => ({ id: item.id, open: item.open })),
    [{ id: 'history:0', open: true }],
  );
  assert.equal(
    await resolveArchiveBody(jsonTab.request, jsonTab.json_body, jsonDocsWithBadBinary),
    '{"msg":"needle"}',
  );

  // 2. Symmetric: active Binary attachment with unreadable inactive JSON -> searchable and archivable with stale JSON blanked.
  const binaryTab = {
    id: 1,
    uuid: UUID_BIN_TAB,
    json_body: '{"stale":"json"}',
    incomplete_body: true,
    incomplete_parts: ['json'],
    request: sampleSavedRequest({ body_format: 'binary' }),
  };
  const binaryDocsWithBadJson = {
    hasRestoredIncompleteBody: format => format === 'json',
    hasPendingRequestRead: () => true,
    hasBinaryFile: () => true,
    ensureJsonBody: async () => {
      throw new Error('JSON file vanished');
    },
    ensureAttachment: async () => validAttachment,
  };
  const searchedBin = await resolveSearchTabSnapshot(binaryTab, binaryDocsWithBadJson);
  assert.equal(searchedBin.incomplete_body, undefined);
  assert.equal(searchedBin.json_body, '');
  assert.deepEqual(searchedBin.attachment, validAttachment);
  assert.deepEqual(
    searchRequests(
      { name: null, url: null, headers: [], body: { kind: 'mime', mime: 'application/octet-stream', conditions: [] } },
      [searchedBin],
      [],
      [],
    ).map(item => ({ id: item.id, open: item.open })),
    [{ id: 'history:1', open: true }],
  );
  assert.deepEqual(
    await resolveArchiveBody(binaryTab.request, '', binaryDocsWithBadJson),
    validAttachment,
  );

  // 3. Active binary failure still blocks archive and flags incomplete in search.
  const binaryDocsWithBadActiveBinary = {
    hasRestoredIncompleteBody: () => false,
    hasPendingRequestRead: () => false,
    hasBinaryFile: () => true,
    ensureJsonBody: async body => body,
    ensureAttachment: async () => {
      throw new Error('Active binary attachment unreadable');
    },
  };
  const searchedFailedBin = await resolveSearchTabSnapshot(binaryTab, binaryDocsWithBadActiveBinary);
  assert.equal(searchedFailedBin.incomplete_body, true);
  await assert.rejects(
    resolveArchiveBody(binaryTab.request, '', binaryDocsWithBadActiveBinary),
    /Active binary attachment unreadable/,
  );
});

test('reopening a byte-identical JSON file during archive or search resolves as complete once the read finishes', async () => {
  const identicalBytes = '{"same":1}';
  const tracker = createIncompleteBodyTracker();

  let pendingRead;
  let pendingBody = identicalBytes;
  let resolveRead;
  const deferredRead = new Promise(resolve => {
    resolveRead = resolve;
  }).finally(() => {
    pendingRead = undefined;
  });
  pendingRead = deferredRead;

  const docs = {
    hasRestoredIncompleteBody: format => tracker.isIncomplete(format),
    hasPendingRequestRead: () => Boolean(pendingRead),
    hasBinaryFile: () => false,
    ensureJsonBody: editorBody => ensurePendingJsonBody(() => pendingRead, () => pendingBody ?? editorBody),
    ensureJsonBodySnapshot: editorBody => ensurePendingJsonBodySnapshot(
      () => pendingRead,
      () => pendingBody ?? editorBody,
      () => tracker.isIncomplete('json'),
    ),
    ensureAttachment: async () => undefined,
  };

  // fillTabSnapshot captured incomplete_parts: ['json'] only because the file read was still pending.
  const filled = {
    id: 0,
    uuid: UUID_OPEN_UNSAVED,
    json_body: identicalBytes,
    incomplete_body: true,
    incomplete_parts: ['json'],
    request: sampleSavedRequest({ body_format: 'json' }),
  };

  const archivePromise = resolveArchiveBody(filled.request, identicalBytes, docs);
  const searchPromise = resolveSearchTabSnapshot(filled, docs);
  const fallbackDocs = { ...docs, ensureJsonBodySnapshot: undefined };
  const fallbackSearchPromise = resolveSearchTabSnapshot(filled, fallbackDocs);

  // Open file finishes with identical bytes on a complete request.
  tracker.beginLoad({ clearIncomplete: true });
  pendingBody = identicalBytes;
  resolveRead(identicalBytes);

  const [archivedBody, searched, fallbackSearched] = await Promise.all([
    archivePromise,
    searchPromise,
    fallbackSearchPromise,
  ]);

  assert.equal(archivedBody, identicalBytes);
  for (const snapshot of [searched, fallbackSearched]) {
    assert.equal(snapshot.json_body, identicalBytes);
    assert.equal(snapshot.incomplete_body, undefined);
    assert.equal(snapshot.incomplete_parts, undefined);
  }
});

test('Replace import skips requests active in another live window so reconciliation and export do not duplicate them', async () => {
  const now = 50 * DAY_MS;
  const { db } = makeDb();
  const retention = { mode: 'entries', entries: 20 };

  // Window A is alive and sends a request with UUID_RUN.
  await markWindowActive(db, 'win-a', now);
  const winATab = {
    id: 0,
    uuid: UUID_RUN,
    name: 'Live request in A',
    color: 0,
    request: sampleSavedRequest({ last_run_at: { epoch_ms: now - 1000, utc_offset_minutes: 0 } }),
    json_body: '{"live":"in-a"}',
  };
  await upsertSharedRunHistory(db, winATab, 'win-a', retention, now - 1000);

  // Window B exports shared history and parses it.
  const winBVisible = visibleSharedHistory(await readSharedHistory(db), 'win-b', new Set());
  assert.equal(winBVisible.length, 1);
  const exportedFromB = await exportEntriesToPayload({
    includeHistory: true,
    includeArchive: false,
    storedHistory: winBVisible,
    retention,
    now,
  });
  const parsed = parseImportPayload(JSON.stringify(exportedFromB), now);

  // Replace in Window B sees that UUID_RUN is owned by live Window A, so it skips UUID_RUN in both preview and commit.
  const existingHistory = await readSharedHistory(db);
  const activeWindows = await readActiveWindowIds(db, now);
  assert.equal(await isWindowActive(db, 'win-a', now), true);
  const isOwnerWindowActive = owner => activeWindows.has(owner);
  const preview = computeImportPreview({
    parsed,
    existingHistory,
    openTabs: [],
    retention,
    isolateOpenTabs: true,
    windowId: 'win-b',
    isOwnerWindowActive,
    now,
  });
  assert.equal(preview.replaceHistoryCount, 0);

  const committed = await commitImportToDatabase(db, {
    parsed,
    mode: 'replace',
    openTabs: [],
    retention,
    windowId: 'win-b',
    now,
  });
  assert.equal(committed.counts.skipped_history, 1);
  assert.equal(committed.counts.added_history, 0);
  assert.deepEqual(committed.nextHistory, []);

  // When Window A reconciles and exports, it keeps UUID_RUN and emits only a single copy.
  const winATabs = [{ ...winATab }];
  assert.deepEqual(reconcileLiveTabUuids(winATabs, committed.nextHistory, 'win-a'), []);
  assert.equal(winATabs[0].uuid, UUID_RUN);
  await upsertSharedRunHistory(db, winATabs[0], 'win-a', retention, now);
  const exportedFromA = await exportEntriesToPayload({
    includeHistory: true,
    includeArchive: false,
    storedHistory: await readSharedHistory(db),
    retention,
    now,
  });
  assert.equal(exportedFromA.history.length, 1);
  assert.equal(exportedFromA.history[0].uuid, UUID_RUN);

  // If Window A is inactive (e.g., closed/expired), Replace still restores UUID_RUN cleanly.
  const inactivePreview = computeImportPreview({
    parsed,
    existingHistory,
    openTabs: [],
    retention,
    isolateOpenTabs: true,
    windowId: 'win-b',
    isOwnerWindowActive: () => false,
    now,
  });
  assert.equal(inactivePreview.replaceHistoryCount, 1);
  const inactiveReplaced = applyImportData({
    parsed,
    mode: 'replace',
    existingHistory,
    openTabs: [],
    retention,
    isolateOpenTabs: true,
    windowId: 'win-b',
    isOwnerWindowActive: () => false,
    now,
  });
  assert.equal(inactiveReplaced.nextHistory.length, 1);
  assert.equal(inactiveReplaced.nextHistory[0].uuid, UUID_RUN);
});

test('export and import preserve distinct colors for non-ASCII case-differing tags like Ä and ä', () => {
  const now = 50 * DAY_MS;
  const tagColors = JSON.stringify([
    { name: 'Ä', color: '#112233' },
    { name: 'ä', color: '#445566' },
    { name: 'Auth', color: '#ABCDEF' },
  ]);
  const exported = buildExportPayload({
    includeHistory: true,
    includeArchive: true,
    openTabs: [{
      id: 0,
      uuid: UUID_OPEN_UNSAVED,
      name: 'Unicode tagged open request',
      color: 0,
      request: sampleSavedRequest({
        tags: [
          { name: 'Ä', color: '#999999' },
          { name: 'ä', color: '#888888' },
          { name: 'auth', color: '#777777' },
        ],
      }),
      json_body: '{}',
    }],
    archived: [{
      id: UUID_ARCH_1,
      archived_at: '2026-12-01T00:00:00.000Z',
      request: sampleArchivedRequest({
        tags: [
          { name: 'Ä', color: '#999999' },
          { name: 'ä', color: '#888888' },
          { name: 'AUTH', color: '#777777' },
        ],
      }),
    }],
    tagColors,
    now,
  });

  assert.deepEqual(exported.history[0].request.tags, [
    { name: 'Ä', color: '#112233' },
    { name: 'ä', color: '#445566' },
    { name: 'auth', color: '#ABCDEF' },
  ]);
  assert.deepEqual(exported.archive[0].request.tags, [
    { name: 'Ä', color: '#112233' },
    { name: 'ä', color: '#445566' },
    { name: 'AUTH', color: '#ABCDEF' },
  ]);

  const parsed = parseImportPayload(JSON.stringify(exported), now);
  const imported = applyImportData({
    parsed,
    mode: 'add',
    retention: { mode: 'entries', entries: 20 },
    now,
  });
  assert.deepEqual(imported.importedTags, [
    { name: 'Ä', color: '#112233' },
    { name: 'ä', color: '#445566' },
    { name: 'AUTH', color: '#ABCDEF' },
  ]);
});

test('commitImportToDatabase Replace rejects concurrent additions matching incoming counts via collection fingerprints', async () => {
  const now = 100 * DAY_MS;
  const { db } = makeDb();

  // Archive initially holds 1 entry and user previews an archive-only Replace with 1 item.
  const { id: firstArchId } = await archiveRequest(db, sampleArchivedRequest({ name: 'Original Arch' }));
  const parsed = parseImportPayload(JSON.stringify({
    format: EXPORT_FORMAT,
    version: EXPORT_VERSION,
    archive: [{
      id: UUID_NEW_ARCH,
      archived_at: '2026-12-01T00:00:00Z',
      request: sampleArchivedRequest({ name: 'Imported Arch' }),
    }],
  }), now);

  const initialFingerprints = computeCollectionFingerprints({ existingArchive: await readArchive(db) });

  // While the Replace confirmation sits open, another window archives a second request.
  const { id: addedWhileOpenId } = await archiveRequest(db, sampleArchivedRequest({ name: 'Added While Dialog Open' }));

  // Even though replaceArchiveCount (1) is unchanged, fingerprint mismatch stops Replace and returns refreshed fingerprints.
  const stale = await commitImportToDatabase(db, {
    parsed,
    mode: 'replace',
    openTabs: [],
    retention: { mode: 'entries', entries: 20 },
    windowId: 'win-a',
    now,
    expectedPreview: {
      replaceHistoryCount: null,
      replaceArchiveCount: 1,
      archiveFingerprint: initialFingerprints.archiveFingerprint,
    },
  });
  assert.ok(stale.stalePreview);
  assert.equal(stale.stalePreview.replaceArchiveCount, 1);
  assert.notEqual(stale.stalePreview.archiveFingerprint, initialFingerprints.archiveFingerprint);
  assert.deepEqual((await readArchive(db)).map(e => e.id).sort(), [firstArchId, addedWhileOpenId].sort());

  // Reconfirming with updated fingerprint commits cleanly.
  const confirmed = await commitImportToDatabase(db, {
    parsed,
    mode: 'replace',
    openTabs: [],
    retention: { mode: 'entries', entries: 20 },
    windowId: 'win-a',
    now,
    expectedPreview: {
      replaceHistoryCount: null,
      replaceArchiveCount: stale.stalePreview.replaceArchiveCount,
      archiveFingerprint: stale.stalePreview.archiveFingerprint,
    },
  });
  assert.equal(confirmed.stalePreview, null);
  assert.deepEqual((await readArchive(db)).map(e => e.id), [UUID_NEW_ARCH]);
});

test('createPendingImportController.markCommitStarted prevents suspendActiveApply from pausing an in-flight IDB commit', () => {
  const controller = createPendingImportController();
  const selectionId = controller.beginSelection();
  assert.equal(controller.setReady(selectionId, { fileName: 'import.json', parsed: { history: [] } }), true);

  // Before commit starts, suspendActiveApply pauses the queued apply.
  const queuedToken = controller.beginApply('replace');
  assert.ok(queuedToken);
  const paused = controller.suspendActiveApply();
  assert.equal(paused.mode, 'replace');
  assert.equal(controller.isCurrentApply(queuedToken), false);
  assert.equal(controller.isApplying(), false);

  // Once markCommitStarted runs, suspendActiveApply leaves the in-flight commit active so its result is not discarded.
  const startedToken = controller.beginApply('replace');
  assert.equal(controller.markCommitStarted(startedToken), true);
  assert.equal(controller.suspendActiveApply(), null);
  assert.equal(controller.isCurrentApply(startedToken), true);
  assert.equal(controller.isApplying(), true);

  controller.finishApply(startedToken, true);
  assert.equal(controller.isApplying(), false);
  assert.equal(controller.beginApply('replace'), null);
});

test('createTransferLockCoordinator enforces single exclusive transfer across tabs, detects locks mid-flight, and releases on crash', async () => {
  // Minimal compliant Web Locks mock supporting { mode: 'exclusive', ifAvailable: true } and { mode: 'shared' } + query().
  const createMockLocks = () => {
    const held = new Map();
    const waiters = new Map();
    let releaseCrashHandle = null;

    const tryGrant = name => {
      const queue = waiters.get(name) ?? [];
      while (queue.length > 0) {
        const next = queue[0];
        const active = held.get(name) ?? [];
        const canGrant = next.mode === 'shared'
          ? active.every(entry => entry.mode === 'shared')
          : active.length === 0;
        if (!canGrant) break;
        queue.shift();
        const token = { name, mode: next.mode };
        active.push(token);
        held.set(name, active);
        const done = () => {
          const current = held.get(name) ?? [];
          const idx = current.indexOf(token);
          if (idx !== -1) current.splice(idx, 1);
          if (current.length === 0) held.delete(name);
          tryGrant(name);
        };
        Promise.resolve()
          .then(() => next.callback({ name, mode: next.mode }))
          .then(
            res => { done(); next.resolve(res); },
            err => { done(); next.reject(err); },
          );
      }
      if (queue.length === 0) waiters.delete(name);
    };

    const request = (name, optionsOrCb, maybeCb) => {
      const options = typeof optionsOrCb === 'function' ? {} : (optionsOrCb ?? {});
      const cb = typeof optionsOrCb === 'function' ? optionsOrCb : maybeCb;
      const mode = options.mode ?? 'exclusive';
      const active = held.get(name) ?? [];
      const blocked = mode === 'shared'
        ? active.some(entry => entry.mode !== 'shared')
        : active.length > 0;
      if (options.ifAvailable && (blocked || (waiters.get(name)?.length ?? 0) > 0)) {
        return Promise.resolve().then(() => cb(null));
      }
      return new Promise((resolve, reject) => {
        const queue = waiters.get(name) ?? [];
        queue.push({ mode, callback: cb, resolve, reject });
        waiters.set(name, queue);
        tryGrant(name);
      });
    };

    return {
      request,
      async query() {
        const entries = [];
        for (const active of held.values()) {
          for (const item of active) entries.push({ name: item.name, mode: item.mode });
        }
        return { held: entries, pending: [] };
      },
      // Simulate a crashed tab abandoning an exclusive import lock without sending a broadcast message.
      simulateCrashableHold(kind = 'import') {
        const tag = kind === 'import' ? TRANSFER_LOCK_IMPORT_NAME : TRANSFER_LOCK_EXPORT_NAME;
        const t1 = { name: TRANSFER_LOCK_NAME, mode: 'exclusive' };
        const t2 = { name: tag, mode: 'exclusive' };
        held.set(TRANSFER_LOCK_NAME, [t1]);
        held.set(tag, [t2]);
        releaseCrashHandle = () => {
          held.delete(TRANSFER_LOCK_NAME);
          held.delete(tag);
          tryGrant(TRANSFER_LOCK_NAME);
          tryGrant(tag);
        };
        return releaseCrashHandle;
      },
    };
  };

  const locks = createMockLocks();
  const changesA = [];
  const changesB = [];
  let tabA;
  let tabB;
  const broadcast = (sender, msg) => {
    for (const target of [tabA, tabB]) {
      if (target) target.handleBroadcastMessage(msg);
    }
  };
  tabA = createTransferLockCoordinator({
    locks,
    windowId: 'win-a',
    postMessage: msg => broadcast('win-a', msg),
    onRemoteBusyChange: kind => changesA.push(kind),
  });
  tabB = createTransferLockCoordinator({
    locks,
    windowId: 'win-b',
    postMessage: msg => broadcast('win-b', msg),
    onRemoteBusyChange: kind => changesB.push(kind),
  });

  let releaseImport;
  const inFlight = new Promise(resolve => { releaseImport = resolve; });
  const runA = tabA.runExclusive('import', () => inFlight);
  await new Promise(resolve => setTimeout(resolve, 10));

  // Tab B sees busy 'import' state immediately via broadcast + locks, and refuses concurrent runExclusive.
  assert.equal(tabA.isLocallyActive(), true);
  assert.equal(tabB.remoteKind(), 'import');
  assert.deepEqual(changesB, ['import']);
  assert.deepEqual(changesA, []);
  await assert.rejects(
    tabB.runExclusive('export', () => {}),
    new RegExp(TRANSFER_BUSY_ERROR.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')),
  );

  // A third tab C opened mid-flight detects 'import' via locks.query() with no broadcast needed, and clears on release.
  const changesC = [];
  const tabC = createTransferLockCoordinator({
    locks,
    windowId: 'win-c',
    onRemoteBusyChange: kind => changesC.push(kind),
  });
  assert.equal(await tabC.syncRemoteState(), 'import');
  assert.deepEqual(changesC, ['import']);

  releaseImport('ok');
  assert.equal(await runA, 'ok');
  await new Promise(resolve => setTimeout(resolve, 15));

  assert.equal(tabB.remoteKind(), null);
  assert.equal(tabC.remoteKind(), null);
  assert.deepEqual(changesB, ['import', null]);
  assert.deepEqual(changesC, ['import', null]);

  // Simulate another tab holding an exclusive lock then crashing without broadcasting: shared waiter clears Tab C automatically.
  const crashRelease = locks.simulateCrashableHold('export');
  assert.equal(await tabC.syncRemoteState(), 'export');
  crashRelease();
  await new Promise(resolve => setTimeout(resolve, 15));
  assert.equal(tabC.remoteKind(), null);

  // Without Web Locks, remote broadcasts do not latch an unexpiring overlay, while local mutual exclusion still applies.
  const noLocksChanges = [];
  const noLocksTab = createTransferLockCoordinator({
    locks: null,
    windowId: 'win-d',
    onRemoteBusyChange: kind => noLocksChanges.push(kind),
  });
  noLocksTab.handleBroadcastMessage({ type: 'transfer-state', sender: 'win-e', active: true, kind: 'import' });
  assert.equal(noLocksTab.remoteKind(), null);
  assert.deepEqual(noLocksChanges, []);

  let releaseNoLocksImport;
  const noLocksInFlight = new Promise(resolve => { releaseNoLocksImport = resolve; });
  const localRun = noLocksTab.runExclusive('import', () => noLocksInFlight);
  assert.equal(noLocksTab.isLocallyActive(), true);
  await assert.rejects(
    noLocksTab.runExclusive('export', () => {}),
    new RegExp(TRANSFER_BUSY_ERROR.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')),
  );
  releaseNoLocksImport('done');
  assert.equal(await localRun, 'done');
  assert.equal(noLocksTab.isLocallyActive(), false);
});
