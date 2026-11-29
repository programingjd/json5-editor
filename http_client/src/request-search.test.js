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
