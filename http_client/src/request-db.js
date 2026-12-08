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

function closeQuietly(db) {
  try {
    db?.close();
  } catch {
    // Best-effort cleanup only.
  }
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

    const detachRequest = (onLateSuccess = null) => {
      clearTimeout(blockedTimer);
      if (!request) return;
      request.onupgradeneeded = request.onerror = request.onblocked = null;
      request.onsuccess = onLateSuccess;
    };

    // `closeLate` closes a connection that only opens after the blocked timeout gave up.
    const failOpen = (error, { closeLate = false } = {}) => {
      if (settled) return;
      settled = true;
      detachRequest(closeLate ? () => closeQuietly(request.result) : null);
      closeQuietly(upgradedDb);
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
        upgradedDb = request.result;
        for (const [storeName, keyPath] of STORE_KEY_PATHS) {
          if (!upgradedDb.objectStoreNames.contains(storeName)) {
            upgradedDb.createObjectStore(storeName, { keyPath });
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
        failOpen(new Error('Browser storage is blocked by another open tab.'), { closeLate: true });
      }, blockedTimeoutMs);
    };

    request.onerror = () => {
      failOpen(upgradeError ?? request.error ?? new Error('Could not open browser storage.'));
    };

    request.onsuccess = () => {
      const db = request.result;
      if (settled) {
        closeQuietly(db);
        return;
      }
      if (upgradeError) {
        failOpen(upgradeError);
        return;
      }
      settled = true;
      detachRequest();
      db.onversionchange = () => {
        closeQuietly(db);
        onClose?.('versionchange', db);
      };
      db.onclose = () => onClose?.('close', db);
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
  const wrap = (method, message) => (...args) => wrapIdbRequest(store[method](...args), message, onError);
  return {
    get: wrap('get', 'Could not read from browser storage.'),
    getAll: wrap('getAll', 'Could not read from browser storage.'),
    put: wrap('put', 'Could not write to browser storage.'),
    delete: wrap('delete', 'Could not delete from browser storage.'),
    clear: wrap('clear', 'Could not clear browser storage.'),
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
    closeQuietly(await pending?.catch(() => null));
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
          closeQuietly(db);
          continue;
        }
        throw normalizeStorageError(error, 'Could not start storage transaction.');
      }

      let firstRequestError = null;
      const noteRequestError = error => {
        if (!firstRequestError) firstRequestError = error;
      };

      // A settled promise ignores later resolve/reject calls, so the first transaction event wins.
      const txDone = new Promise((resolve, reject) => {
        tx.oncomplete = () => resolve();
        tx.onerror = () => reject(normalizeStorageError(tx.error ?? firstRequestError, 'Browser storage transaction failed.'));
        tx.onabort = () => reject(normalizeStorageError(tx.error ?? firstRequestError, 'Browser storage transaction was aborted.'));
      });
      txDone.catch(() => {});

      const stores = Object.fromEntries(names.map(storeName =>
        [storeName, wrapObjectStore(tx.objectStore(storeName), noteRequestError)]));

      let result;
      try {
        result = await executor(stores, tx);
      } catch (error) {
        try {
          tx.abort();
        } catch {
          // Ignore if transaction already committed or aborted.
        }
        await txDone.catch(() => {});
        throw normalizeStorageError(error, 'Browser storage transaction failed.');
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
