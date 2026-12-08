export const DB_NAME = 'gpui-http-client.v1';
export const DB_VERSION = 1;
export const STORE_HISTORY = 'history';
export const STORE_ARCHIVE = 'archive';
export const STORE_OPEN_TABS = 'open_tabs';
export const STORE_META = 'meta';
export const SYNC_CHANNEL_NAME = 'gpui-http-client.sync.v1';

const STORE_KEY_PATHS = [
  [STORE_HISTORY, 'uuid'],
  [STORE_ARCHIVE, 'id'],
  [STORE_OPEN_TABS, 'window_id'],
  [STORE_META, 'key'],
];

export function normalizeStorageError(error, fallbackMessage = 'Browser storage error.') {
  if (error instanceof Error && error.message) return error;
  const message = typeof error === 'string' && error.length > 0
    ? error
    : (error?.message || fallbackMessage);
  const normalized = new Error(message);
  if (typeof error?.name === 'string' && error.name) {
    normalized.name = error.name;
  }
  return normalized;
}

export function formatStorageError(error, fallbackMessage = 'Browser storage error.') {
  const normalized = normalizeStorageError(error, fallbackMessage);
  if (normalized.name === 'QuotaExceededError') {
    return 'Browser storage is full. Free up space or remove older saved requests.';
  }
  return normalized.message;
}

export function openRequestDatabase(
  idbFactory = globalThis.indexedDB,
  { name = DB_NAME, version = DB_VERSION, blockedTimeoutMs = 5000, onClose = null } = {},
) {
  if (!idbFactory || typeof idbFactory.open !== 'function') {
    return Promise.reject(new Error('IndexedDB is unavailable in this browser context.'));
  }
  return new Promise((resolve, reject) => {
    let settled = false;
    let blockedTimer;
    let upgradedDb = null;
    let upgradeError = null;
    let request = null;

    const closeLateConnection = () => {
      const target = request;
      if (target) target.onsuccess = null;
      try {
        target?.result?.close();
      } catch {
        // Best-effort cleanup only.
      }
    };

    const cleanup = ({ preserveLateSuccessClose = false } = {}) => {
      if (blockedTimer !== undefined) {
        clearTimeout(blockedTimer);
        blockedTimer = undefined;
      }
      if (!request) return;
      request.onupgradeneeded = null;
      request.onsuccess = preserveLateSuccessClose ? closeLateConnection : null;
      request.onerror = null;
      request.onblocked = null;
    };

    const failOpen = (error, options = {}) => {
      if (settled) return;
      settled = true;
      cleanup(options);
      if (upgradedDb) {
        try {
          upgradedDb.close();
        } catch {
          // Best-effort cleanup only.
        }
        upgradedDb = null;
      }
      reject(normalizeStorageError(error, 'Could not open browser storage.'));
    };

    try {
      request = idbFactory.open(name, version);
    } catch (error) {
      failOpen(error);
      return;
    }

    request.onupgradeneeded = () => {
      try {
        const db = request.result;
        upgradedDb = db;
        for (const [storeName, keyPath] of STORE_KEY_PATHS) {
          if (!db.objectStoreNames.contains(storeName)) {
            db.createObjectStore(storeName, { keyPath });
          }
        }
      } catch (error) {
        upgradeError = normalizeStorageError(error, 'Could not initialize browser storage.');
        try {
          request.transaction?.abort();
        } catch {
          // Ignore abort failures on closed upgrade transaction.
        }
      }
    };

    request.onblocked = () => {
      if (settled || blockedTimer !== undefined) return;
      blockedTimer = setTimeout(() => {
        failOpen(new Error('Browser storage is blocked by another open tab.'), {
          preserveLateSuccessClose: true,
        });
      }, blockedTimeoutMs);
    };

    request.onerror = () => {
      failOpen(upgradeError ?? request.error ?? new Error('Could not open browser storage.'));
    };

    request.onsuccess = () => {
      const db = request.result;
      if (settled) {
        try {
          db?.close();
        } catch {
          // Best-effort cleanup only.
        }
        return;
      }
      if (upgradeError) {
        failOpen(upgradeError);
        return;
      }
      settled = true;
      cleanup();
      db.onversionchange = () => {
        try {
          db.close();
        } catch {
          // Ignore close errors during version change.
        }
        onClose?.('versionchange', db);
      };
      db.onclose = () => {
        onClose?.('close', db);
      };
      resolve(db);
    };
  });
}

function wrapIdbRequest(request, fallbackMessage, onError) {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => {
      const error = normalizeStorageError(request.error, fallbackMessage);
      onError?.(error);
      reject(error);
    };
  });
}

function wrapObjectStore(store, onError) {
  return {
    get: key => wrapIdbRequest(store.get(key), 'Could not read from browser storage.', onError),
    getAll: () => wrapIdbRequest(store.getAll(), 'Could not read from browser storage.', onError),
    put: value => wrapIdbRequest(store.put(value), 'Could not write to browser storage.', onError),
    delete: key => wrapIdbRequest(store.delete(key), 'Could not delete from browser storage.', onError),
    clear: () => wrapIdbRequest(store.clear(), 'Could not clear browser storage.', onError),
  };
}

export function createRequestDatabase({
  idbFactory = globalThis.indexedDB,
  name = DB_NAME,
  version = DB_VERSION,
  blockedTimeoutMs = 5000,
} = {}) {
  let dbPromise = null;

  const ensureOpen = () => {
    if (!dbPromise) {
      const pending = openRequestDatabase(idbFactory, {
        name,
        version,
        blockedTimeoutMs,
        onClose: () => {
          if (dbPromise === pending) dbPromise = null;
        },
      }).catch(error => {
        if (dbPromise === pending) dbPromise = null;
        throw error;
      });
      dbPromise = pending;
    }
    return dbPromise;
  };

  const close = async () => {
    const pending = dbPromise;
    dbPromise = null;
    if (!pending) return;
    try {
      const db = await pending;
      db.close();
    } catch {
      // Ignore close errors.
    }
  };

  const runTransaction = async (storeNames, mode, executor) => {
    const names = Array.isArray(storeNames) ? storeNames : [storeNames];
    for (let attempt = 0; attempt < 2; attempt += 1) {
      const db = await ensureOpen();
      let tx;
      try {
        tx = db.transaction(names, mode);
      } catch (error) {
        if (error?.name === 'InvalidStateError' && attempt === 0) {
          dbPromise = null;
          try {
            db.close();
          } catch {
            // Ignore close errors.
          }
          continue;
        }
        throw normalizeStorageError(error, 'Could not start storage transaction.');
      }

      let firstRequestError = null;
      const noteRequestError = error => {
        if (!firstRequestError) firstRequestError = error;
      };

      const txDone = new Promise((resolve, reject) => {
        let settled = false;
        tx.oncomplete = () => {
          if (settled) return;
          settled = true;
          resolve();
        };
        tx.onerror = () => {
          if (settled) return;
          settled = true;
          reject(normalizeStorageError(tx.error ?? firstRequestError, 'Browser storage transaction failed.'));
        };
        tx.onabort = () => {
          if (settled) return;
          settled = true;
          reject(normalizeStorageError(tx.error ?? firstRequestError, 'Browser storage transaction was aborted.'));
        };
      });
      txDone.catch(() => {});

      const stores = {};
      for (const storeName of names) {
        stores[storeName] = wrapObjectStore(tx.objectStore(storeName), noteRequestError);
      }

      let result;
      try {
        result = await executor(stores, tx);
      } catch (error) {
        const executorError = normalizeStorageError(error, 'Browser storage transaction failed.');
        try {
          tx.abort();
        } catch {
          // Ignore if transaction already committed or aborted.
        }
        await txDone.catch(() => {});
        throw executorError;
      }

      await txDone;
      return result;
    }
    throw new Error('Could not complete browser storage transaction.');
  };

  return {
    ensureOpen,
    close,
    runTransaction,
  };
}
