import assert from 'node:assert/strict';
import test from 'node:test';
import {
  DB_NAME, STORE_ARCHIVE, STORE_HISTORY, STORE_META, STORE_OPEN_TABS,
  createRequestDatabase, formatStorageError, openRequestDatabase,
} from './request-db.js';
import { createMemoryIndexedDB } from './test-idb.js';

test('openRequestDatabase rejects unavailable, failing, or blocked IndexedDB factories clearly', async () => {
  await assert.rejects(
    openRequestDatabase(null),
    /IndexedDB is unavailable/,
  );

  const openFailure = Object.assign(new Error('Permission denied'), { name: 'SecurityError' });
  await assert.rejects(
    openRequestDatabase(createMemoryIndexedDB({ failOpen: openFailure })),
    error => error.name === 'SecurityError' && error.message === 'Permission denied',
  );

  const blockedIdb = createMemoryIndexedDB({ blockOpen: true });
  await assert.rejects(
    openRequestDatabase(blockedIdb, { blockedTimeoutMs: 15 }),
    /blocked by another open tab/,
  );
  blockedIdb.setBlocked(false);
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.equal(blockedIdb.getOpenConnectionCount(), 0);
});

test('createRequestDatabase rolls back multi-store transactions atomically on quota, write, read, and executor errors', async () => {
  const idb = createMemoryIndexedDB();
  const db = createRequestDatabase({ idbFactory: idb });

  const sampleBlob = new Blob([new Uint8Array([1, 2, 3, 4])], { type: 'application/octet-stream' });
  await db.runTransaction([STORE_ARCHIVE, STORE_HISTORY, STORE_OPEN_TABS, STORE_META], 'readwrite', async stores => {
    await stores.archive.put({ id: 'arch-1', archived_at: '2026-12-01T00:00:00Z', order: 1, request: { method: 'GET', url: 'https://example.com', body_format: 'no_body', body: '' } });
    await stores.history.put({ uuid: 'hist-1', history_id: 'hist-1', attachment: { name: 'bin.dat', type: 'application/octet-stream', last_modified: 1000, blob: sampleBlob } });
    await stores.meta.put({ key: 'request-tags', value: '[]' });
  });

  // Verify native Blob round-tripped out of IndexedDB without base64 bloat.
  const loaded = await db.runTransaction([STORE_HISTORY], 'readonly', stores => stores.history.get('hist-1'));
  assert.equal(loaded.attachment.blob instanceof Blob, true);
  assert.deepEqual([...new Uint8Array(await loaded.attachment.blob.arrayBuffer())], [1, 2, 3, 4]);

  // QuotaExceededError rolls back multi-store writes atomically without partial state.
  idb.setQuota(200);
  await assert.rejects(
    db.runTransaction([STORE_ARCHIVE, STORE_HISTORY], 'readwrite', async stores => {
      await stores.archive.put({ id: 'arch-2', archived_at: '2026-12-02T00:00:00Z', order: 2, request: { method: 'GET', url: 'https://example.com/2', body_format: 'no_body', body: '' } });
      await stores.history.put({ uuid: 'hist-2', history_id: 'hist-2', json_body: 'x'.repeat(500) });
    }),
    error => error.name === 'QuotaExceededError',
  );
  assert.equal(idb.getStoreSnapshot(DB_NAME, STORE_ARCHIVE).length, 1);
  assert.equal(idb.getStoreSnapshot(DB_NAME, STORE_HISTORY).length, 1);

  // Explicit error inside executor aborts and rolls back earlier writes in the same transaction.
  idb.setQuota(Infinity);
  await assert.rejects(
    db.runTransaction([STORE_ARCHIVE, STORE_HISTORY], 'readwrite', async stores => {
      await stores.archive.put({ id: 'arch-3', archived_at: '2026-12-03T00:00:00Z', order: 3, request: { method: 'GET', url: 'https://example.com/3', body_format: 'no_body', body: '' } });
      throw new Error('Abort partial write');
    }),
    /Abort partial write/,
  );
  assert.equal(idb.getStoreSnapshot(DB_NAME, STORE_ARCHIVE).length, 1);

  // Injected read and write errors propagate cleanly without swallowing errors.
  idb.setFailRead(new Error('Disk sector unreadable'));
  await assert.rejects(
    db.runTransaction([STORE_HISTORY], 'readonly', stores => stores.history.getAll()),
    /Disk sector unreadable/,
  );
  idb.setFailRead(null);

  idb.setFailWrite(Object.assign(new Error('Write I/O failed'), { name: 'UnknownError' }));
  await assert.rejects(
    db.runTransaction([STORE_META], 'readwrite', stores => stores.meta.put({ key: 'k', value: 'v' })),
    /Write I\/O failed/,
  );
  idb.setFailWrite(null);

  // Recover automatically after versionchange / close events.
  idb.triggerVersionChange();
  await db.runTransaction([STORE_META], 'readwrite', stores => stores.meta.put({ key: 'recovered', value: '1' }));
  const recovered = await db.runTransaction([STORE_META], 'readonly', stores => stores.meta.get('recovered'));
  assert.equal(recovered?.value, '1');

  idb.triggerClose();
  const afterClose = await db.runTransaction([STORE_META], 'readonly', stores => stores.meta.get('recovered'));
  assert.equal(afterClose?.value, '1');

  assert.match(formatStorageError(Object.assign(new Error('Full'), { name: 'QuotaExceededError' })), /storage is full/);
  assert.equal(formatStorageError(new Error('Custom read error')), 'Custom read error');
  await db.close();
});
