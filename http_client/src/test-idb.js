import { STORE_HISTORY, createRequestDatabase, normalizeStorageError } from './request-db.js';

function estimateRecordSize(value, seen = new Set()) {
  if (value == null) return 4;
  if (typeof value === 'boolean') return 4;
  if (typeof value === 'number') return 8;
  if (typeof value === 'string') return value.length;
  if (typeof Blob !== 'undefined' && value instanceof Blob) return value.size;
  if (typeof value !== 'object') return 8;
  if (seen.has(value)) return 0;
  seen.add(value);
  let total = 2;
  if (Array.isArray(value)) {
    for (const item of value) total += estimateRecordSize(item, seen) + 1;
    return total;
  }
  for (const [key, item] of Object.entries(value)) {
    if (item === undefined) continue;
    total += key.length + 4 + estimateRecordSize(item, seen);
  }
  return total;
}

function cloneRecord(value) {
  return value === undefined ? undefined : structuredClone(value);
}

function makeDomError(message, name) {
  const error = new Error(message);
  error.name = name;
  return error;
}

export function createMemoryIndexedDB({
  quotaBytes = Infinity,
  failOpen = null,
  blockOpen = false,
  failRead = null,
  failWrite = null,
} = {}) {
  let currentQuota = quotaBytes;
  let currentFailOpen = failOpen;
  let currentBlocked = blockOpen;
  let currentFailRead = failRead;
  let currentFailWrite = failWrite;

  const databases = new Map();
  const openConnections = new Set();
  const blockedOpens = [];

  const resolveHook = (hook, context) => {
    if (!hook) return null;
    try {
      const value = typeof hook === 'function' ? hook(context) : hook;
      return value ? normalizeStorageError(value) : null;
    } catch (error) {
      return normalizeStorageError(error);
    }
  };

  const totalSizeWithOverrides = (dbRecord, overrides) => {
    let bytes = 0;
    for (const [storeName, storeDef] of dbRecord.stores.entries()) {
      const records = overrides.has(storeName) ? overrides.get(storeName) : storeDef.records;
      for (const value of records.values()) {
        bytes += estimateRecordSize(value);
      }
    }
    return bytes;
  };

  const drainPendingTxs = dbRecord => {
    const conflicts = (a, b) => {
      if (a.mode !== 'readwrite' && b.mode !== 'readwrite') return false;
      for (const storeName of a.names) {
        if (b.names.has(storeName)) return true;
      }
      return false;
    };
    for (let index = 0; index < dbRecord.pendingTxs.length; index += 1) {
      const candidate = dbRecord.pendingTxs[index];
      if (candidate.active || candidate.finished) continue;
      let blocked = false;
      for (let earlierIndex = 0; earlierIndex < index; earlierIndex += 1) {
        const earlier = dbRecord.pendingTxs[earlierIndex];
        if (!earlier.finished && conflicts(earlier, candidate)) {
          blocked = true;
          break;
        }
      }
      if (!blocked) {
        candidate.activate();
      }
    }
  };

  const createConnection = (name, dbRecord) => {
    const db = {
      name,
      version: dbRecord.version,
      _closed: false,
      onversionchange: null,
      onclose: null,
      objectStoreNames: {
        contains: storeName => dbRecord.stores.has(storeName),
      },
      createObjectStore: (storeName, { keyPath }) => {
        if (!dbRecord.stores.has(storeName)) {
          dbRecord.stores.set(storeName, { keyPath, records: new Map() });
        }
        return db.objectStoreNames;
      },
      close: () => {
        if (db._closed) return;
        db._closed = true;
        openConnections.delete(db);
      },
      transaction: (storeNames, mode = 'readonly') => {
        if (db._closed) {
          throw makeDomError('IndexedDB connection is closed.', 'InvalidStateError');
        }
        const names = Array.isArray(storeNames) ? storeNames : [storeNames];
        for (const storeName of names) {
          if (!dbRecord.stores.has(storeName)) {
            throw makeDomError(`Object store "${storeName}" was not found.`, 'NotFoundError');
          }
        }
        let pendingRequests = 0;
        let finished = false;
        let aborted = false;
        let commitTimer = null;

        const txState = {
          names: new Set(names),
          mode,
          active: false,
          finished: false,
          queuedOps: [],
          staged: null,
          activate: null,
        };

        const scheduleFinalize = () => {
          if (!txState.active || finished || pendingRequests > 0 || commitTimer !== null) return;
          commitTimer = setTimeout(finalize, 0);
        };

        const finalize = () => {
          commitTimer = null;
          if (!txState.active || finished || pendingRequests > 0) return;
          finished = true;
          txState.finished = true;
          const idx = dbRecord.pendingTxs.indexOf(txState);
          if (idx !== -1) dbRecord.pendingTxs.splice(idx, 1);
          if (aborted) {
            tx.onerror?.({ target: tx });
            tx.onabort?.({ target: tx });
            drainPendingTxs(dbRecord);
            return;
          }
          if (mode === 'readwrite') {
            const nextBytes = totalSizeWithOverrides(dbRecord, txState.staged);
            if (nextBytes > currentQuota) {
              tx.error = makeDomError('Browser storage quota exceeded.', 'QuotaExceededError');
              tx.onerror?.({ target: tx });
              tx.onabort?.({ target: tx });
              drainPendingTxs(dbRecord);
              return;
            }
            for (const [storeName, records] of txState.staged.entries()) {
              dbRecord.stores.get(storeName).records = records;
            }
          }
          tx.oncomplete?.({ target: tx });
          drainPendingTxs(dbRecord);
        };

        txState.activate = () => {
          if (txState.active || txState.finished) return;
          txState.active = true;
          txState.staged = new Map();
          for (const storeName of names) {
            txState.staged.set(storeName, new Map(dbRecord.stores.get(storeName).records));
          }
          const ops = txState.queuedOps.splice(0, txState.queuedOps.length);
          for (const runOp of ops) runOp();
          scheduleFinalize();
        };

        const tx = {
          mode,
          error: null,
          oncomplete: null,
          onerror: null,
          onabort: null,
          abort: () => {
            if (finished || aborted) return;
            aborted = true;
            if (!tx.error) tx.error = makeDomError('Transaction aborted.', 'AbortError');
            if (txState.active) {
              scheduleFinalize();
              return;
            }
            txState.active = true;
            const ops = txState.queuedOps.splice(0, txState.queuedOps.length);
            for (const runOp of ops) runOp();
            scheduleFinalize();
          },
          objectStore: storeName => {
            const storeDef = dbRecord.stores.get(storeName);
            if (!storeDef || !txState.names.has(storeName)) {
              throw makeDomError(`Object store "${storeName}" is not in this transaction.`, 'NotFoundError');
            }
            const enqueue = (op, isWrite, action) => {
              if (finished || aborted) {
                throw makeDomError('Transaction is no longer active.', 'TransactionInactiveError');
              }
              if (isWrite && mode === 'readonly') {
                throw makeDomError('Cannot write inside a readonly transaction.', 'ReadOnlyError');
              }
              pendingRequests += 1;
              const request = {
                result: undefined,
                error: null,
                onsuccess: null,
                onerror: null,
              };
              const runOp = () => {
                if (commitTimer !== null) {
                  clearTimeout(commitTimer);
                  commitTimer = null;
                }
                queueMicrotask(() => {
                  pendingRequests -= 1;
                  if (aborted) {
                    request.error = tx.error ?? makeDomError('Transaction aborted.', 'AbortError');
                    request.onerror?.({ target: request });
                    scheduleFinalize();
                    return;
                  }
                  const injected = isWrite
                    ? resolveHook(currentFailWrite, { storeName, op })
                    : resolveHook(currentFailRead, { storeName, op });
                  if (injected) {
                    request.error = injected;
                    if (!tx.error) tx.error = injected;
                    aborted = true;
                    request.onerror?.({ target: request });
                    scheduleFinalize();
                    return;
                  }
                  try {
                    const storeMap = txState.staged.get(storeName);
                    request.result = action(storeMap);
                    request.onsuccess?.({ target: request });
                  } catch (error) {
                    const normalized = normalizeStorageError(error);
                    request.error = normalized;
                    if (!tx.error) tx.error = normalized;
                    aborted = true;
                    request.onerror?.({ target: request });
                  }
                  scheduleFinalize();
                });
              };
              if (txState.active) {
                runOp();
              } else {
                txState.queuedOps.push(runOp);
              }
              return request;
            };

            return {
              get: key => enqueue('get', false, storeMap => cloneRecord(storeMap.get(key))),
              getAll: () => enqueue('getAll', false, storeMap => Array.from(storeMap.values(), cloneRecord)),
              put: value => enqueue('put', true, storeMap => {
                const key = value?.[storeDef.keyPath];
                if (key === undefined || key === null) {
                  throw makeDomError(`Missing key "${storeDef.keyPath}".`, 'DataError');
                }
                storeMap.set(key, cloneRecord(value));
                return key;
              }),
              delete: key => enqueue('delete', true, storeMap => {
                storeMap.delete(key);
              }),
              clear: () => enqueue('clear', true, storeMap => {
                storeMap.clear();
              }),
            };
          },
        };

        dbRecord.pendingTxs.push(txState);
        drainPendingTxs(dbRecord);
        return tx;
      },
    };
    openConnections.add(db);
    return db;
  };

  const completeOpen = ({ name, version, request }) => {
    const openError = resolveHook(currentFailOpen, { name, version });
    if (openError) {
      request.error = openError;
      request.onerror?.({ target: request });
      return;
    }
    if (currentBlocked) {
      blockedOpens.push({ name, version, request });
      request.onblocked?.({ target: request });
      return;
    }
    let dbRecord = databases.get(name);
    const needsUpgrade = !dbRecord || dbRecord.version < version;
    if (!dbRecord) {
      dbRecord = { version, stores: new Map(), pendingTxs: [] };
      databases.set(name, dbRecord);
    } else if (version > dbRecord.version) {
      dbRecord.version = version;
    }
    const db = createConnection(name, dbRecord);
    request.result = db;
    if (needsUpgrade) {
      let upgradeAborted = false;
      request.transaction = {
        abort: () => {
          upgradeAborted = true;
        },
      };
      request.onupgradeneeded?.({ target: request });
      request.transaction = null;
      if (upgradeAborted) {
        db.close();
        request.result = null;
        request.error = makeDomError('Upgrade aborted.', 'AbortError');
        request.onerror?.({ target: request });
        return;
      }
    }
    request.onsuccess?.({ target: request });
  };

  return {
    open(name, version = 1) {
      const request = {
        result: null,
        error: null,
        transaction: null,
        onupgradeneeded: null,
        onsuccess: null,
        onerror: null,
        onblocked: null,
      };
      queueMicrotask(() => completeOpen({ name, version, request }));
      return request;
    },
    setQuota(bytes) {
      currentQuota = bytes;
    },
    setFailOpen(hook) {
      currentFailOpen = hook;
    },
    setBlocked(blocked) {
      currentBlocked = Boolean(blocked);
      if (!currentBlocked && blockedOpens.length > 0) {
        const pending = blockedOpens.splice(0, blockedOpens.length);
        queueMicrotask(() => {
          for (const entry of pending) {
            completeOpen(entry);
          }
        });
      }
    },
    setFailRead(hook) {
      currentFailRead = hook;
    },
    setFailWrite(hook) {
      currentFailWrite = hook;
    },
    triggerVersionChange() {
      for (const db of Array.from(openConnections)) {
        db.onversionchange?.({ target: db });
      }
    },
    triggerClose() {
      for (const db of Array.from(openConnections)) {
        db.close();
        db.onclose?.({ target: db });
      }
    },
    getStoreSnapshot(name, storeName) {
      const store = databases.get(name)?.stores.get(storeName);
      return store ? Array.from(store.records.values(), cloneRecord) : [];
    },
    getTotalBytes(name) {
      const dbRecord = databases.get(name);
      return dbRecord ? totalSizeWithOverrides(dbRecord, new Map()) : 0;
    },
    getOpenConnectionCount() {
      return openConnections.size;
    },
  };
}

export function createTestDatabase(options = {}) {
  const idb = createMemoryIndexedDB(options);
  return { idb, db: createRequestDatabase({ idbFactory: idb }) };
}

export function seedHistory(db, entries) {
  return db.runTransaction([STORE_HISTORY], 'readwrite', async stores => {
    for (const entry of entries) await stores.history.put(entry);
  });
}
