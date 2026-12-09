import assert from 'node:assert/strict';
import test from 'node:test';
import {
  archiveRequest, attachmentToDataUrl, clearArchive, dataUrlToStoredAttachment,
  listArchivedRequestsFromEntries, readArchive, readArchivedPreviewFromEntries,
  readArchivedRequest, removeArchivedRequest, restoreBinaryFile, serializeBinaryFile,
} from './request-archive.js';
import { STORE_ARCHIVE, STORE_HISTORY, createRequestDatabase } from './request-db.js';
import { createMemoryIndexedDB } from './test-idb.js';

const writeArchive = (db, entries) => db.runTransaction([STORE_ARCHIVE], 'readwrite', async stores => {
  for (const [index, entry] of entries.entries()) await stores.archive.put({ order: index + 1, ...entry });
});
const listArchivedRequests = async db => listArchivedRequestsFromEntries(await readArchive(db));
const readArchivedPreview = async (db, id, revision) => readArchivedPreviewFromEntries(await readArchive(db), id, revision);

test('rearchiving a restored request adds a new entry and preserves the original', async () => {
  const idb = createMemoryIndexedDB();
  const db = createRequestDatabase({ idbFactory: idb });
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
    body: {
      name: 'file.bin',
      type: 'application/octet-stream',
      last_modified: 1000,
      blob: new Blob([new Uint8Array([0, 255])], { type: 'application/octet-stream' }),
    },
  };

  await writeArchive(db, [
    { id: 'first', archived_at: '2026-11-27T00:00:00Z', request: first },
    { id: 'second', archived_at: '2026-11-28T00:00:00Z', request: second },
  ]);

  assert.deepEqual(await listArchivedRequests(db), [
    { id: 'second', name: 'Binary upload', tags: [{ name: 'Uploads', color: '#3B82F6' }], method: 'POST', url: 'https://example.com/b' },
    { id: 'first', method: 'POST', url: 'https://example.com/a', ...dates },
  ]);
  assert.deepEqual(await readArchivedRequest(db, 'first'), first);
  assert.deepEqual(await readArchivedPreview(db, 'first'), {
    headers: 'Accept: */*', body: { kind: 'text', text: '{"a":1}' },
  });
  assert.deepEqual(await readArchivedPreview(db, 'second'), {
    headers: '', body: { kind: 'attachment', name: 'file.bin', media_type: 'application/octet-stream' },
  });

  const restored = await readArchivedRequest(db, 'first');
  restored.body = '{"a":2}';
  await archiveRequest(db, restored);
  const [copy, ...existing] = await listArchivedRequests(db);
  assert.deepEqual(existing.map(entry => entry.id), ['second', 'first']);
  assert.notEqual(copy.id, 'first');
  assert.deepEqual(copy.created_at, dates.created_at);
  assert.deepEqual(copy.last_run_at, dates.last_run_at);
  assert.deepEqual(await readArchivedRequest(db, copy.id), restored);
  assert.deepEqual(await readArchivedRequest(db, 'first'), first);

  await removeArchivedRequest(db, 'first');
  await assert.rejects(() => readArchivedRequest(db, 'first'), /no longer in the archive/);
  assert.deepEqual(await readArchivedRequest(db, copy.id), restored);
  const loadedSecond = await readArchivedRequest(db, 'second');
  assert.equal(loadedSecond.body.blob instanceof Blob, true);
  assert.deepEqual([...new Uint8Array(await loadedSecond.body.blob.arrayBuffer())], [0, 255]);
});

test('overwriting a restored request replaces the existing entry and falls back if missing', async () => {
  const db = createRequestDatabase({ idbFactory: createMemoryIndexedDB() });
  const first = { method: 'POST', url: 'https://example.com/a', body: '{"a":1}' };
  const second = { method: 'GET', url: 'https://example.com/b', body: '' };
  await writeArchive(db, [
    { id: 'first', archived_at: '2026-11-27T00:00:00Z', request: first },
    { id: 'second', archived_at: '2026-11-28T00:00:00Z', request: second },
  ]);

  const updated = { method: 'POST', url: 'https://example.com/a', body: '{"a":2}' };
  const returned = await archiveRequest(db, updated, 'first');
  assert.equal(returned.id, 'first');
  assert.deepEqual((await listArchivedRequests(db)).map(entry => entry.id), ['first', 'second']);
  assert.deepEqual(await readArchivedRequest(db, 'first'), updated);

  const fallback = { method: 'PUT', url: 'https://example.com/c', body: '{"c":3}' };
  const fallbackResult = await archiveRequest(db, fallback, 'missing-id');
  assert.notEqual(fallbackResult.id, 'missing-id');
  assert.deepEqual((await listArchivedRequests(db)).map(entry => entry.id), [fallbackResult.id, 'first', 'second']);
  assert.deepEqual(await readArchivedRequest(db, fallbackResult.id), fallback);
});

test('serializes files into native Blobs, restores exact File bytes, and converts to/from export data URLs', async () => {
  const inputFile = new File([new Uint8Array([0, 255, 42])], 'payload.bin', {
    type: 'application/octet-stream',
    lastModified: 1000,
  });
  const stored = await serializeBinaryFile(inputFile);
  assert.equal(stored.name, 'payload.bin');
  assert.equal(stored.type, 'application/octet-stream');
  assert.equal(stored.last_modified, 1000);
  assert.equal(stored.blob instanceof Blob, true);

  const restoredFromBlob = restoreBinaryFile(stored);
  assert.equal(restoredFromBlob.name, 'payload.bin');
  assert.equal(restoredFromBlob.type, 'application/octet-stream');
  assert.equal(restoredFromBlob.lastModified, 1000);
  assert.deepEqual([...new Uint8Array(await restoredFromBlob.arrayBuffer())], [0, 255, 42]);

  const exported = await attachmentToDataUrl(stored);
  assert.deepEqual(exported, {
    name: 'payload.bin',
    type: 'application/octet-stream',
    last_modified: 1000,
    data: 'data:application/octet-stream;base64,AP8q',
  });

  const imported = dataUrlToStoredAttachment(exported);
  assert.equal(imported.blob instanceof Blob, true);
  assert.deepEqual([...new Uint8Array(await imported.blob.arrayBuffer())], [0, 255, 42]);

  const legacyRestored = restoreBinaryFile({
    name: 'legacy.bin',
    type: 'application/octet-stream',
    last_modified: 1000,
    data: 'data:application/octet-stream;base64,AP8=',
  });
  assert.deepEqual([...new Uint8Array(await legacyRestored.arrayBuffer())], [0, 255]);
  assert.equal(restoreBinaryFile(''), undefined);
  assert.throws(() => restoreBinaryFile({ name: 'invalid.bin', data: 'invalid' }), /invalid/);
});

test('archive read and remove enforce displayed revision, unlink history atomically, and propagate IDB errors', async () => {
  const idb = createMemoryIndexedDB();
  const db = createRequestDatabase({ idbFactory: idb });

  const { id } = await archiveRequest(db, { method: 'GET', url: 'https://example.com/alpha', name: 'Alpha', body: '' });
  const [initialListed] = await listArchivedRequests(db);
  assert.equal(typeof initialListed.revision, 'string');
  assert.ok(initialListed.revision.length > 0);

  await archiveRequest(db, { method: 'POST', url: 'https://example.com/beta', name: 'Beta', body: '{"b":1}' }, id);
  const [updatedListed] = await listArchivedRequests(db);
  assert.notEqual(updatedListed.revision, initialListed.revision);

  await assert.rejects(() => readArchivedRequest(db, id, initialListed.revision), /changed or replaced/);
  await assert.rejects(() => readArchivedRequest(db, id, ''), /changed or replaced/);
  await assert.rejects(() => readArchivedPreview(db, id, initialListed.revision), /changed or replaced/);
  await assert.rejects(() => readArchivedPreview(db, id, ''), /changed or replaced/);
  await assert.rejects(() => removeArchivedRequest(db, id, initialListed.revision), /changed or replaced/);
  assert.equal((await readArchivedRequest(db, id, updatedListed.revision)).name, 'Beta');
  assert.deepEqual(await readArchivedPreview(db, id, updatedListed.revision), {
    headers: '',
    body: { kind: 'text', text: '{"b":1}' },
  });

  // Seed a linked history entry and remove archive -> unlinks archive_id in the same atomic transaction.
  await db.runTransaction([STORE_HISTORY], 'readwrite', stores =>
    stores.history.put({
      uuid: '00000000-0000-4000-8000-000000000099',
      history_id: '00000000-0000-4000-8000-000000000099',
      archive_id: id,
      revision: 'rev-h-1',
      closed_at: 1000,
    }));
  const removed = await removeArchivedRequest(db, id, updatedListed.revision);
  assert.equal(removed.archive.length, 0);
  assert.equal(removed.history[0].archive_id, undefined);
  assert.notEqual(removed.history[0].revision, 'rev-h-1');
  await assert.rejects(() => removeArchivedRequest(db, id, updatedListed.revision), /no longer in the archive/);

  // Injected read errors propagate rather than masquerading as empty storage.
  idb.setFailRead(new Error('IndexedDB read failure'));
  await assert.rejects(() => readArchive(db), /IndexedDB read failure/);
  idb.setFailRead(null);
});

test('archiveRequest overwrite enforces expectedRevision and rejects overwriting a concurrently replaced or deleted entry', async () => {
  const db = createRequestDatabase({ idbFactory: createMemoryIndexedDB() });

  const legacyId = 'legacy-arch-id';
  await writeArchive(db, [{ id: legacyId, archived_at: '2026-11-27T00:00:00Z', request: { method: 'GET', url: 'https://example.com/legacy', name: 'Legacy', body: '' } }]);
  await archiveRequest(db, { method: 'GET', url: 'https://example.com/legacy-edited', name: 'Legacy Edited', body: '' }, legacyId, '');

  const { id } = await archiveRequest(db, { method: 'GET', url: 'https://example.com/original', name: 'Original', body: '' });
  const initialRevision = (await listArchivedRequests(db)).find(entry => entry.id === id).revision;
  assert.ok(initialRevision);

  const importedBody = { method: 'POST', url: 'https://example.com/imported', name: 'Imported Copy', body: '{"imported":true}' };
  const importedRevision = 'imported-rev-1';
  const updatedEntries = (await readArchive(db)).map(entry => (
    entry.id === id
      ? { ...entry, revision: importedRevision, request: importedBody }
      : entry
  ));
  await writeArchive(db, updatedEntries);

  // Note arg order: (db, request, replaceId, expectedRevision).
  await assert.rejects(
    () => archiveRequest(db, { method: 'GET', url: 'https://example.com/stale-edit', name: 'Stale Edit', body: '' }, id, initialRevision),
    /changed or replaced/,
  );
  assert.deepEqual(await readArchivedRequest(db, id, importedRevision), importedBody);

  const nextBody = { method: 'PUT', url: 'https://example.com/fresh-edit', name: 'Fresh Edit', body: '{"ok":true}' };
  await archiveRequest(db, nextBody, id, importedRevision);
  const currentListed = (await listArchivedRequests(db)).find(entry => entry.id === id);
  assert.notEqual(currentListed.revision, importedRevision);
  assert.deepEqual(await readArchivedRequest(db, id, currentListed.revision), nextBody);

  await removeArchivedRequest(db, id, currentListed.revision);
  await assert.rejects(
    () => archiveRequest(db, nextBody, id, currentListed.revision),
    /no longer in the archive/,
  );
  assert.equal((await listArchivedRequests(db)).some(entry => entry.id === id), false);

  const fallback = await archiveRequest(db, { method: 'GET', url: 'https://example.com/fallback', body: '' }, 'missing-id');
  assert.notEqual(fallback.id, 'missing-id');
});

test('clearArchive removes all archived entries and unlinks history rows atomically', async () => {
  const db = createRequestDatabase({ idbFactory: createMemoryIndexedDB() });
  const first = await archiveRequest(db, { method: 'GET', url: 'https://example.com/one', body: '' });
  const second = await archiveRequest(db, { method: 'POST', url: 'https://example.com/two', body: '{"x":1}' });

  await db.runTransaction([STORE_HISTORY], 'readwrite', async stores => {
    await stores.history.put({
      uuid: '00000000-0000-4000-8000-000000000101',
      history_id: '00000000-0000-4000-8000-000000000101',
      archive_id: first.id,
      revision: 'rev-linked-1',
      closed_at: 1000,
    });
    await stores.history.put({
      uuid: '00000000-0000-4000-8000-000000000102',
      history_id: '00000000-0000-4000-8000-000000000102',
      archive_id: second.id,
      revision: 'rev-linked-2',
      closed_at: 2000,
    });
    await stores.history.put({
      uuid: '00000000-0000-4000-8000-000000000103',
      history_id: '00000000-0000-4000-8000-000000000103',
      revision: 'rev-unlinked',
      closed_at: 3000,
    });
  });

  const cleared = await clearArchive(db);
  assert.deepEqual(cleared.archive, []);
  assert.deepEqual(await readArchive(db), []);

  const byId = new Map(cleared.history.map(item => [item.uuid, item]));
  const unlinkedOne = byId.get('00000000-0000-4000-8000-000000000101');
  const unlinkedTwo = byId.get('00000000-0000-4000-8000-000000000102');
  const untouched = byId.get('00000000-0000-4000-8000-000000000103');
  assert.equal('archive_id' in unlinkedOne, false);
  assert.equal('archive_id' in unlinkedTwo, false);
  assert.notEqual(unlinkedOne.revision, 'rev-linked-1');
  assert.notEqual(unlinkedTwo.revision, 'rev-linked-2');
  assert.equal(untouched.revision, 'rev-unlinked');

  const storedHistory = await db.runTransaction([STORE_HISTORY], 'readonly', stores => stores.history.getAll());
  assert.equal(storedHistory.length, 3);
  assert.equal(storedHistory.some(item => item.archive_id != null), false);

  const clearedEmpty = await clearArchive(db);
  assert.deepEqual(clearedEmpty.archive, []);
  assert.equal(clearedEmpty.history.length, 3);
});
