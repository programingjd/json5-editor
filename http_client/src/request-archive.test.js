import assert from 'node:assert/strict';
import test from 'node:test';
import {
  archiveRequest, listArchivedRequests, readArchivedPreview, readArchivedRequest, removeArchivedRequest, restoreBinaryFile,
} from './request-archive.js';

test('rearchiving a restored request adds a new entry and preserves the original', () => {
  const getStorage = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  const key = 'json5-http-client.archived-requests';
  const dates = {
    created_at: { epoch_ms: 1760000000000, utc_offset_minutes: 120 },
    last_run_at: { epoch_ms: 1760000001000, utc_offset_minutes: 60 },
  };
  const first = { method: 'POST', url: 'https://example.com/a', headers: 'Accept: */*', body: '{"a":1}', ...dates };
  const second = {
    name: 'Binary upload',
    tags: [{ name: 'Uploads', color: '#3B82F6' }],
    method: 'POST',
    url: 'https://example.com/b',
    body_format: 'binary',
    body: { name: 'file.bin', type: 'application/octet-stream', data: 'data:application/octet-stream;base64,AP8=' },
  };
  const storage = new Map([[key, JSON.stringify([
    { id: 'first', archived_at: '2026-11-27T00:00:00Z', request: first },
    { id: 'second', archived_at: '2026-11-28T00:00:00Z', request: second },
  ])]]);
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    value: {
      getItem: name => storage.get(name),
      setItem: (name, value) => storage.set(name, value),
    },
  });
  try {
    assert.deepEqual(listArchivedRequests(), [
      { id: 'second', name: 'Binary upload', tags: [{ name: 'Uploads', color: '#3B82F6' }], method: 'POST', url: 'https://example.com/b' },
      { id: 'first', method: 'POST', url: 'https://example.com/a', ...dates },
    ]);
    assert.deepEqual(readArchivedRequest('first'), first);
    assert.deepEqual(readArchivedPreview('first'), {
      headers: 'Accept: */*', body: { kind: 'text', text: '{"a":1}' },
    });
    assert.deepEqual(readArchivedPreview('second'), {
      headers: '', body: { kind: 'attachment', name: 'file.bin', media_type: 'application/octet-stream' },
    });
    const restored = readArchivedRequest('first');
    restored.body = '{"a":2}';
    archiveRequest(restored);
    const [copy, ...existing] = listArchivedRequests();
    assert.deepEqual(existing.map(entry => entry.id), ['second', 'first']);
    assert.notEqual(copy.id, 'first');
    assert.deepEqual(copy.created_at, dates.created_at);
    assert.deepEqual(copy.last_run_at, dates.last_run_at);
    assert.deepEqual(readArchivedRequest(copy.id), restored);
    assert.deepEqual(readArchivedRequest('first'), first);
    removeArchivedRequest('first');
    assert.throws(() => readArchivedRequest('first'), /no longer in the archive/);
    assert.deepEqual(readArchivedRequest(copy.id), restored);
    assert.deepEqual(readArchivedRequest('second'), second);
  } finally {
    if (getStorage) Object.defineProperty(globalThis, 'localStorage', getStorage);
    else delete globalThis.localStorage;
  }
});

test('overwriting a restored request replaces the existing entry and falls back if missing', () => {
  const getStorage = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  const key = 'json5-http-client.archived-requests';
  const first = { method: 'POST', url: 'https://example.com/a', body: '{"a":1}' };
  const second = { method: 'GET', url: 'https://example.com/b', body: '' };
  const storage = new Map([[key, JSON.stringify([
    { id: 'first', archived_at: '2026-11-27T00:00:00Z', request: first },
    { id: 'second', archived_at: '2026-11-28T00:00:00Z', request: second },
  ])]]);
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    value: {
      getItem: name => storage.get(name),
      setItem: (name, value) => storage.set(name, value),
    },
  });
  try {
    const updated = { method: 'POST', url: 'https://example.com/a', body: '{"a":2}' };
    const returnedId = archiveRequest(updated, 'first');
    assert.equal(returnedId, 'first');
    assert.deepEqual(listArchivedRequests().map(entry => entry.id), ['first', 'second']);
    assert.deepEqual(readArchivedRequest('first'), updated);

    const fallback = { method: 'PUT', url: 'https://example.com/c', body: '{"c":3}' };
    const fallbackId = archiveRequest(fallback, 'missing-id');
    assert.notEqual(fallbackId, 'missing-id');
    assert.deepEqual(listArchivedRequests().map(entry => entry.id), [fallbackId, 'first', 'second']);
    assert.deepEqual(readArchivedRequest(fallbackId), fallback);
  } finally {
    if (getStorage) Object.defineProperty(globalThis, 'localStorage', getStorage);
    else delete globalThis.localStorage;
  }
});

test('restores the file metadata and exact bytes from an archived attachment', async () => {
  const file = restoreBinaryFile({
    name: 'payload.bin',
    type: 'application/octet-stream',
    last_modified: 1000,
    data: 'data:application/octet-stream;base64,AP8=',
  });
  assert.equal(file.name, 'payload.bin');
  assert.equal(file.type, 'application/octet-stream');
  assert.equal(file.lastModified, 1000);
  assert.deepEqual([...new Uint8Array(await file.arrayBuffer())], [0, 255]);
  assert.equal(restoreBinaryFile(''), undefined);
  assert.throws(() => restoreBinaryFile({ name: 'invalid.bin', data: 'invalid' }), /invalid/);
});
