import assert from 'node:assert/strict';
import test from 'node:test';
import { searchRequests } from './request-search.js';

const match = (value, mode = 'contains') => ({ value, mode });
const search = (filters = {}) => ({
  name: null, url: null, headers: [], body: { kind: 'any', conditions: [] }, ...filters,
});
const createTab = (id, name, url, body, rows = []) => ({
  id, name, json_body: body, request: { method: 'POST', url, headers: { rows }, body_format: 'json' },
});

test('combines case sensitivity with contains, exact match and regex', () => {
  const active = ['Report', 'report', 'Report draft']
    .map((name, id) => createTab(id, name, 'https://example.com', ''));
  const cases = [
    ['contains', 'Report', [0, 1, 2], [0, 2]],
    ['exact', 'Report', [0, 1], [0]],
    ['regex', '^Report$', [0, 1], [0]],
  ];
  for (const [mode, value, folded, sensitive] of cases) {
    for (const [case_sensitive, expected] of [[false, folded], [true, sensitive]]) {
      const filters = search({ name: { mode, value, case_sensitive } });
      assert.deepEqual(searchRequests(filters, active, [], []).map(row => row.id),
        expected.map(id => `history:${id}`));
    }
  }
});

test('combines selected sources with inclusive local creation and last sent dates', () => {
  const tab = createTab(1, 'Date check', 'https://example.com', '{}');
  Object.assign(tab.request, {
    created_at: { epoch_ms: Date.parse('2026-11-28T23:00:00Z'), utc_offset_minutes: 60 },
    last_run_at: { epoch_ms: Date.parse('2026-11-30T04:59:59Z'), utc_offset_minutes: -300 },
  });
  const { last_run_at, ...unsent } = tab.request;
  const closed = [{ ...tab, id: 2 }, { ...tab, id: 3, request: unsent }];
  const archived = [{ id: 'saved', request: tab.request }];
  const filters = search({
    sources: { open: false, history: true, archive: true },
    created: { from: '2026-11-29' },
    last_sent: { through: '2026-11-29' },
  });
  assert.deepEqual(searchRequests(filters, [tab], closed, archived).map(entry => entry.id), [
    'history:2', 'archive:saved',
  ]);
  assert.throws(() => searchRequests({ ...filters, created: { from: '2026-02-29' } }, [], [], []),
    /valid creation start date/);
  assert.throws(() => searchRequests({ ...filters, last_sent: { from: '2026-11-30', through: '2026-11-29' } }, [], [], []),
    /start date must be on or before/);
});

test('combines name, URL path, headers, MIME type and all body conditions', () => {
  const headers = [
    { name: 'X-Tag', value: 'release-42' },
    { name: 'X-Flag', value: '' },
    { name: 'X-Disabled', value: 'secret', enabled: false },
    { name: 'Content-Type', value: 'Application/JSON; charset=utf-8' },
  ];
  const body = '{"status":"ok","version":42}';
  const url = 'https://example.com/api?trace=true';
  const active = [
    createTab(1, 'Release check', url, body, headers),
    createTab(2, 'Release extra', url, '{"status":"ok"}', headers),
    createTab(3, 'Release check', url, body, headers.filter(row => row.name !== 'X-Flag')),
  ];
  const filters = search({
    name: match('^Release ', 'regex'),
    url: { ...match('/api', 'exact'), path_only: true, include_query: false },
    headers: [{ name: 'x-tag', value: match('release-\\d+', 'regex') }, { name: 'X-FLAG' }],
    body: {
      kind: 'mime', mime: 'application/json',
      conditions: [match('"status":"ok"'), match('42[}]$', 'regex')],
    },
  });
  assert.deepEqual(searchRequests(filters, active, [], []).map(result => result.id), ['history:1']);
  assert.deepEqual(searchRequests(search({ headers: [{ name: 'X-Disabled' }] }), active, [], []), []);
  filters.url.include_query = true;
  assert.deepEqual(searchRequests(filters, active, [], []), []);
  filters.url.value = '/api?trace=true';
  assert.equal(searchRequests(filters, active, [], []).length, 1);
});

test('selects empty bodies across sources and keeps distinct result IDs', () => {
  const tab = createTab(4, 'Closed', 'https://example.com', '');
  const archived = { id: '4', request: {
    name: 'Archived', method: 'PUT', url: 'https://example.com',
    headers: 'Accept: */*', body_format: 'no_body',
  } };
  const filters = search({ body: { kind: 'empty', conditions: [match('ignored')] } });
  assert.deepEqual(searchRequests(filters, [], [tab], [archived]).map(result => result.id),
    ['history:4', 'archive:4']);
  assert.throws(() => searchRequests(search({ name: match('[', 'regex') }), [], [], []), /name/);
});

test('filters by selected tags case-insensitively and returns request tags on summaries', () => {
  const authTag = { name: 'Auth', color: '#3B82F6' };
  const prodTag = { name: 'Production', color: '#EF4444' };
  const activeTab = createTab(1, 'Login', 'https://example.com/login', '{}');
  activeTab.request.tags = [authTag, prodTag];
  const closedTab = createTab(2, 'Health', 'https://example.com/health', '{}');
  closedTab.request.tags = [prodTag];
  const archived = {
    id: 'saved-1',
    request: {
      name: 'Archived login',
      method: 'POST',
      url: 'https://example.com/oauth',
      headers: '',
      body_format: 'no_body',
      tags: [{ name: 'auth', color: '#3B82F6' }, prodTag],
    },
  };

  const results = searchRequests(
    search({ tags: ['AUTH', 'production'] }),
    [activeTab],
    [closedTab],
    [archived],
  );
  assert.deepEqual(results.map(entry => ({ id: entry.id, name: entry.name, tags: entry.tags })), [
    { id: 'history:1', name: 'Login', tags: [authTag, prodTag] },
    { id: 'archive:saved-1', name: 'Archived login', tags: [{ name: 'auth', color: '#3B82F6' }, prodTag] },
  ]);
});

test('includes archive_id on archived search results and restored history tabs', () => {
  const activeRestored = { ...createTab(1, 'Restored open', 'https://example.com/1', '{}'), archive_id: 'arch-1' };
  const activePlain = createTab(2, 'Plain open', 'https://example.com/2', '{}');
  const closedRestored = { ...createTab(3, 'Restored closed', 'https://example.com/3', '{}'), archive_id: 'arch-3' };
  const archived = {
    id: 'arch-1',
    request: {
      name: 'Archived one',
      method: 'GET',
      url: 'https://example.com/1',
      headers: '',
      body_format: 'no_body',
    },
  };

  const results = searchRequests(search(), [activeRestored, activePlain], [closedRestored], [archived]);
  assert.deepEqual(
    results.map(({ id, archive_id }) => ({ id, archive_id })),
    [
      { id: 'history:1', archive_id: 'arch-1' },
      { id: 'history:2', archive_id: undefined },
      { id: 'history:3', archive_id: 'arch-3' },
      { id: 'archive:arch-1', archive_id: 'arch-1' },
    ],
  );
});

test('shared closed history uses uuid history_id without colliding with open tab id 0', () => {
  const activeTab = createTab(0, undefined, 'https://example.com/active', '{}');
  const closedFromOtherTab = {
    ...createTab(0, 'From other tab', 'https://example.com/other', '{}'),
    history_id: 'hist-uuid-0',
    closed_at: 1000,
  };
  const results = searchRequests(search(), [activeTab], [closedFromOtherTab], []);
  assert.deepEqual(
    results.map(({ id, name }) => ({ id, name })),
    [
      { id: 'history:0', name: 'Request' },
      { id: 'history:hist-uuid-0', name: 'From other tab' },
    ],
  );
});

test('deduplicates closed history entries whose uuid matches an open tab', () => {
  const activeTab = {
    ...createTab(0, 'Live tab', 'https://example.com/live', '{}'),
    uuid: 'shared-uuid-1',
  };
  const duplicateRunCopy = {
    ...createTab(4, 'Stored run copy', 'https://example.com/live', '{}'),
    uuid: 'shared-uuid-1',
    history_id: 'shared-uuid-1',
    closed_at: 1000,
  };
  const distinctClosed = {
    ...createTab(2, 'Closed tab', 'https://example.com/closed', '{}'),
    uuid: 'closed-uuid-2',
    history_id: 'closed-uuid-2',
    closed_at: 900,
  };
  const results = searchRequests(search(), [activeTab], [duplicateRunCopy, distinctClosed], []);
  assert.deepEqual(
    results.map(({ id, name }) => ({ id, name })),
    [
      { id: 'history:0', name: 'Live tab' },
      { id: 'history:closed-uuid-2', name: 'Closed tab' },
    ],
  );
});

test('marks active tab search matches with open: true and leaves closed history and archive unmarked', () => {
  const activeTab = createTab(0, 'Active request', 'https://example.com/item', '{}');
  const legacyClosed = {
    ...createTab(0, 'Legacy closed 0', 'https://example.com/item', '{}'),
    closed_at: 1000,
  };
  const archived = {
    id: 'arch-1',
    request: {
      name: 'Archived item',
      method: 'GET',
      url: 'https://example.com/item',
      headers: '',
      body_format: 'no_body',
    },
  };

  const results = searchRequests(search(), [activeTab], [legacyClosed], [archived]);
  assert.deepEqual(
    results.map(({ id, name, open }) => ({ id, name, open: open ?? false })),
    [
      { id: 'history:0', name: 'Active request', open: true },
      { id: 'history:0', name: 'Legacy closed 0', open: false },
      { id: 'archive:arch-1', name: 'Archived item', open: false },
    ],
  );
});

test('excludes provisional closed history entries carrying a close_token from search results', () => {
  const provisional = {
    ...createTab(0, 'Pending file read', 'https://example.com/upload', ''),
    uuid: 'provisional-uuid',
    history_id: 'provisional-uuid',
    close_token: 'close-tok-1',
    closed_at: 2000,
  };
  const committed = {
    ...createTab(1, 'Committed empty', 'https://example.com/empty', ''),
    uuid: 'committed-uuid',
    history_id: 'committed-uuid',
    closed_at: 1000,
  };

  const results = searchRequests(
    search({ body: { kind: 'empty', conditions: [] } }),
    [],
    [provisional, committed],
    [],
  );
  assert.deepEqual(results.map(entry => entry.id), ['history:committed-uuid']);
});

test('search results propagate revisions for closed history and archived entries while omitting them on open tabs', () => {
  const activeTab = createTab(0, 'Open', 'https://example.com/open', '{}');
  const closed = {
    ...createTab(1, 'Closed', 'https://example.com/closed', '{}'),
    uuid: 'hist-rev-uuid',
    history_id: 'hist-rev-uuid',
    revision: 'rev-hist-1',
    closed_at: 1000,
  };
  const archived = {
    id: 'arch-rev-id',
    revision: 'rev-arch-1',
    request: {
      name: 'Archived',
      method: 'GET',
      url: 'https://example.com/arch',
      headers: '',
      body_format: 'no_body',
    },
  };

  const results = searchRequests(search(), [activeTab], [closed], [archived]);
  assert.deepEqual(
    results.map(({ id, revision }) => ({ id, revision })),
    [
      { id: 'history:0', revision: undefined },
      { id: 'history:hist-rev-uuid', revision: 'rev-hist-1' },
      { id: 'archive:arch-rev-id', revision: 'rev-arch-1' },
    ],
  );
});

test('incomplete binary and JSON entries match metadata queries but are excluded from Empty and other body filters', () => {
  const incompleteOpenBinary = {
    id: 0,
    name: 'Open Incomplete Binary',
    incomplete_body: true,
    json_body: '',
    request: { method: 'POST', url: 'https://example.com/upload', headers: { rows: [] }, body_format: 'binary' },
  };
  const incompleteClosedJson = {
    ...createTab(1, 'Closed Incomplete JSON', 'https://example.com/stale', '{"stale":true}'),
    uuid: 'hist-incomplete-json',
    history_id: 'hist-incomplete-json',
    incomplete_body: true,
    closed_at: 1000,
  };
  const genuineEmpty = {
    id: 2,
    name: 'Genuine Empty',
    json_body: '',
    request: { method: 'GET', url: 'https://example.com/empty', headers: { rows: [] }, body_format: 'no_body' },
  };
  const archivedEmptyBinary = {
    id: 'arch-empty-bin',
    request: { name: 'Archived Empty Binary', method: 'POST', url: 'https://example.com/bin', headers: '', body_format: 'binary', body: '' },
  };

  // Empty body filter excludes incomplete binary/JSON entries while matching genuine empty ones.
  assert.deepEqual(
    searchRequests(
      search({ body: { kind: 'empty', conditions: [] } }),
      [incompleteOpenBinary, genuineEmpty],
      [incompleteClosedJson],
      [archivedEmptyBinary],
    ).map(row => row.id),
    ['history:2', 'archive:arch-empty-bin'],
  );

  // Content and MIME body filters also exclude incomplete entries instead of matching stale/missing content.
  assert.deepEqual(
    searchRequests(
      search({ body: { kind: 'any', conditions: [match('stale')] } }),
      [incompleteOpenBinary],
      [incompleteClosedJson],
      [],
    ),
    [],
  );
  assert.deepEqual(
    searchRequests(
      search({ body: { kind: 'mime', mime: 'application/octet-stream', conditions: [] } }),
      [incompleteOpenBinary],
      [],
      [],
    ),
    [],
  );

  // Metadata-only search still finds incomplete entries for inspection or cleanup.
  assert.deepEqual(
    searchRequests(
      search({ url: { mode: 'contains', value: 'example.com', case_sensitive: false } }),
      [incompleteOpenBinary],
      [incompleteClosedJson],
      [],
    ).map(row => row.id),
    ['history:0', 'history:hist-incomplete-json'],
  );
});

test('failed-close rows with close_failed stay discoverable by metadata while excluded from body filters and provisional in-flight rows stay hidden', () => {
  const inFlightProvisional = {
    ...createTab(0, 'Still Saving', 'https://example.com/saving', '{"draft":1}'),
    uuid: 'hist-inflight',
    history_id: 'hist-inflight',
    close_token: 'tok-live',
    closed_at: 1000,
  };
  const failedClose = {
    ...createTab(1, 'Quota Failed Binary', 'https://example.com/failed', ''),
    uuid: 'hist-failed',
    history_id: 'hist-failed',
    close_token: 'tok-failed',
    close_failed: true,
    closed_at: 2000,
    request: { method: 'POST', url: 'https://example.com/failed', headers: { rows: [] }, body_format: 'binary' },
  };

  assert.deepEqual(
    searchRequests(
      search({ url: { mode: 'contains', value: 'example.com', case_sensitive: false } }),
      [],
      [inFlightProvisional, failedClose],
      [],
    ).map(row => row.id),
    ['history:hist-failed'],
  );

  for (const body of [
    { kind: 'empty', conditions: [] },
    { kind: 'mime', mime: 'application/octet-stream', conditions: [] },
    { kind: 'any', conditions: [match('Quota')] },
  ]) {
    assert.deepEqual(
      searchRequests(search({ body }), [], [inFlightProvisional, failedClose], []),
      [],
    );
  }
});

test('recognizes empty and non-empty native Blob attachments in binary requests', () => {
  const emptyBlobTab = {
    id: 0,
    name: 'Empty Blob',
    attachment: { name: 'empty.pdf', type: 'application/pdf', blob: new Blob([], { type: 'application/pdf' }) },
    request: { method: 'POST', url: 'https://example.com/empty-bin', headers: { rows: [] }, body_format: 'binary' },
  };
  const nonEmptyBlobArchive = {
    id: 'arch-blob',
    request: {
      name: 'Non-empty Blob',
      method: 'POST',
      url: 'https://example.com/blob',
      headers: '',
      body_format: 'binary',
      body: { name: 'upload.bin', type: 'application/octet-stream', blob: new Blob([new Uint8Array([1, 2])], { type: 'application/octet-stream' }) },
    },
  };

  assert.deepEqual(
    searchRequests(search({ body: { kind: 'empty', conditions: [] } }), [emptyBlobTab], [], [nonEmptyBlobArchive]).map(r => r.id),
    ['history:0'],
  );
  assert.deepEqual(
    searchRequests(search({ body: { kind: 'mime', mime: 'application/octet-stream', conditions: [] } }), [emptyBlobTab], [], [nonEmptyBlobArchive]).map(r => r.id),
    ['archive:arch-blob'],
  );
});
