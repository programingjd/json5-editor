import { STORE_ARCHIVE, STORE_HISTORY } from './request-db.js';

export const ARCHIVE_KEY = 'json5-http-client.archived-requests';
const BASE64_DATA_URL_RE = /^data:([^,]*);base64,([\s\S]*)$/;
const BASE64_CHUNK_BYTES = 0x8000;

export function sortArchiveEntries(entries) {
  return [...entries].sort((a, b) => {
    const orderA = Number.isFinite(a?.order) ? a.order : Number.MAX_SAFE_INTEGER;
    const orderB = Number.isFinite(b?.order) ? b.order : Number.MAX_SAFE_INTEGER;
    return orderA - orderB
      || String(a?.archived_at ?? '').localeCompare(String(b?.archived_at ?? ''))
      || String(a?.id ?? '').localeCompare(String(b?.id ?? ''));
  });
}

export async function readArchive(db) {
  return db.runTransaction([STORE_ARCHIVE], 'readonly', async stores =>
    sortArchiveEntries(await stores.archive.getAll()));
}

export async function writeArchive(db, entries) {
  const ordered = entries.map((entry, index) => ({
    ...entry,
    order: Number.isFinite(entry?.order) ? entry.order : index + 1,
  }));
  await db.runTransaction([STORE_ARCHIVE], 'readwrite', async stores => {
    await stores.archive.clear();
    for (const entry of ordered) {
      await stores.archive.put(entry);
    }
  });
  return sortArchiveEntries(ordered);
}

export async function archiveRequest(db, request, replaceId, expectedRevision = undefined) {
  const archived_at = new Date().toISOString();
  const revision = crypto.randomUUID();
  return db.runTransaction([STORE_ARCHIVE], 'readwrite', async stores => {
    const entries = sortArchiveEntries(await stores.archive.getAll());
    const nextOrder = entries.reduce(
      (max, entry) => Math.max(max, Number.isFinite(entry?.order) ? entry.order : 0),
      0,
    ) + 1;
    if (typeof replaceId === 'string' && replaceId.length > 0) {
      const index = entries.findIndex(entry => entry.id === replaceId);
      if (index !== -1) {
        if (expectedRevision !== undefined && (entries[index].revision ?? '') !== expectedRevision) {
          throw new Error('This archived request was changed or replaced. Reload and try again.');
        }
        const replacement = { id: replaceId, archived_at, revision, order: nextOrder, request };
        await stores.archive.put(replacement);
        entries.splice(index, 1);
        entries.push(replacement);
        return { id: replaceId, entries: sortArchiveEntries(entries) };
      }
      if (expectedRevision !== undefined) {
        throw new Error('This request is no longer in the archive.');
      }
    }
    const id = crypto.randomUUID();
    const inserted = { id, archived_at, revision, order: nextOrder, request };
    await stores.archive.put(inserted);
    entries.push(inserted);
    return { id, entries: sortArchiveEntries(entries) };
  });
}

export function listArchivedRequestsFromEntries(entries) {
  return [...sortArchiveEntries(entries)].reverse().map(({ id, revision, request }) => ({
    id,
    method: request.method,
    url: request.url,
    ...(revision != null && { revision }),
    ...(request.name != null && { name: request.name }),
    ...(Array.isArray(request.tags) && request.tags.length > 0 && { tags: request.tags }),
    ...(request.created_at != null && { created_at: request.created_at }),
    ...(request.last_run_at != null && { last_run_at: request.last_run_at }),
  }));
}

export async function listArchivedRequests(db) {
  return listArchivedRequestsFromEntries(await readArchive(db));
}

export function readArchivedPreviewFromEntries(entries, id, expectedRevision = undefined) {
  const entry = entries.find(item => item.id === id);
  if (!entry) throw new Error('This request is no longer in the archive.');
  if (expectedRevision !== undefined && (entry.revision ?? '') !== expectedRevision) {
    throw new Error('This archived request was changed or replaced. Reload and try again.');
  }
  return requestPreview(entry.request);
}

export async function readArchivedRequest(db, id, expectedRevision = undefined) {
  const entry = await db.runTransaction([STORE_ARCHIVE], 'readonly', stores => stores.archive.get(id));
  if (!entry) throw new Error('This request is no longer in the archive.');
  if (expectedRevision !== undefined && (entry.revision ?? '') !== expectedRevision) {
    throw new Error('This archived request was changed or replaced. Reload and try again.');
  }
  return entry.request;
}

export async function readArchivedPreview(db, id, expectedRevision = undefined) {
  return requestPreview(await readArchivedRequest(db, id, expectedRevision));
}

export function requestPreview({ headers = '', body_format: format, body }) {
  if (format === 'no_body' || body == null || body === '') {
    return { headers, body: { kind: 'empty' } };
  }
  if (format === 'binary') {
    if (typeof body.name !== 'string') throw new Error('The saved attachment is invalid.');
    return { headers, body: { kind: 'attachment', name: body.name, media_type: body.type ?? '' } };
  }
  if (typeof body !== 'string') throw new Error('The saved request body is invalid.');
  return { headers, body: { kind: 'text', text: body } };
}

export async function removeArchivedRequest(
  db,
  id,
  expectedRevision = undefined,
  { clearHistoryLinks = true } = {},
) {
  const storeNames = clearHistoryLinks ? [STORE_ARCHIVE, STORE_HISTORY] : [STORE_ARCHIVE];
  return db.runTransaction(storeNames, 'readwrite', async stores => {
    const entry = await stores.archive.get(id);
    if (!entry) {
      if (expectedRevision !== undefined) throw new Error('This request is no longer in the archive.');
      const [archiveEntries, historyEntries] = await Promise.all([
        stores.archive.getAll(),
        clearHistoryLinks ? stores.history.getAll() : Promise.resolve(undefined),
      ]);
      return { archive: sortArchiveEntries(archiveEntries), history: historyEntries };
    }
    if (expectedRevision !== undefined && (entry.revision ?? '') !== expectedRevision) {
      throw new Error('This archived request was changed or replaced. Reload and try again.');
    }
    await stores.archive.delete(id);
    const [archiveEntries, historyEntries] = await Promise.all([
      stores.archive.getAll(),
      clearHistoryLinks ? stores.history.getAll() : Promise.resolve(undefined),
    ]);
    if (clearHistoryLinks && Array.isArray(historyEntries)) {
      for (let index = 0; index < historyEntries.length; index += 1) {
        const item = historyEntries[index];
        if (item?.archive_id !== id) continue;
        const { archive_id: _archiveId, ...rest } = item;
        const updated = { ...rest, revision: crypto.randomUUID() };
        historyEntries[index] = updated;
        await stores.history.put(updated);
      }
    }
    return {
      archive: sortArchiveEntries(archiveEntries),
      history: historyEntries,
    };
  });
}

export async function serializeBinaryFile(file) {
  const buffer = await file.arrayBuffer();
  const type = file.type ?? '';
  const blob = new Blob([buffer], { type });
  return {
    name: file.name,
    type,
    last_modified: Number.isFinite(file.lastModified) ? file.lastModified : 0,
    blob,
    blob_id: crypto.randomUUID(),
  };
}

export function restoreBinaryFile(body) {
  if (body === '' || body == null) return undefined;
  if (typeof body?.name !== 'string') {
    throw new Error('The archived attachment is invalid.');
  }
  if (typeof Blob !== 'undefined' && body.blob instanceof Blob) {
    const type = body.type ?? body.blob.type ?? '';
    return new File([body.blob], body.name, {
      type,
      lastModified: Number.isFinite(body.last_modified) ? body.last_modified : 0,
    });
  }
  if (typeof body.data !== 'string') {
    throw new Error('The archived attachment is invalid.');
  }
  const data = /^data:[^,]*;base64,([\s\S]*)$/.exec(body.data)?.[1];
  if (data === undefined) throw new Error('The archived attachment is invalid.');
  const bytes = Uint8Array.from(atob(data), char => char.charCodeAt(0));
  return new File([bytes], body.name, { type: body.type, lastModified: body.last_modified });
}

export async function attachmentToDataUrl(stored) {
  if (stored === '' || stored == null) return '';
  if (typeof stored?.name !== 'string') {
    throw new Error('The saved attachment is invalid.');
  }
  if (typeof stored.data === 'string') {
    return {
      name: stored.name,
      type: typeof stored.type === 'string' ? stored.type : '',
      last_modified: Number.isFinite(stored.last_modified) ? stored.last_modified : 0,
      data: stored.data,
    };
  }
  if (typeof Blob !== 'undefined' && stored.blob instanceof Blob) {
    const bytes = new Uint8Array(await stored.blob.arrayBuffer());
    let binary = '';
    for (let offset = 0; offset < bytes.length; offset += BASE64_CHUNK_BYTES) {
      binary += String.fromCharCode(...bytes.subarray(offset, offset + BASE64_CHUNK_BYTES));
    }
    const type = typeof stored.type === 'string' && stored.type
      ? stored.type
      : (stored.blob.type || '');
    return {
      name: stored.name,
      type,
      last_modified: Number.isFinite(stored.last_modified) ? stored.last_modified : 0,
      data: `data:${type};base64,${btoa(binary)}`,
    };
  }
  throw new Error('The saved attachment is invalid.');
}

export function dataUrlToStoredAttachment(attachment) {
  if (attachment === '' || attachment == null) return '';
  if (typeof attachment?.name !== 'string') {
    throw new Error('The archived attachment is invalid.');
  }
  if (typeof Blob !== 'undefined' && attachment.blob instanceof Blob) {
    const type = typeof attachment.type === 'string' ? attachment.type : (attachment.blob.type || '');
    return {
      name: attachment.name,
      type,
      last_modified: Number.isFinite(attachment.last_modified) ? attachment.last_modified : 0,
      blob: attachment.blob,
      blob_id: attachment.blob_id ?? crypto.randomUUID(),
    };
  }
  if (typeof attachment.data !== 'string') {
    throw new Error('The archived attachment is invalid.');
  }
  const match = BASE64_DATA_URL_RE.exec(attachment.data);
  if (!match) throw new Error('The archived attachment is invalid.');
  const bytes = Uint8Array.from(atob(match[2]), char => char.charCodeAt(0));
  const type = typeof attachment.type === 'string' && attachment.type ? attachment.type : match[1];
  return {
    name: attachment.name,
    type,
    last_modified: Number.isFinite(attachment.last_modified) ? attachment.last_modified : 0,
    blob: new Blob([bytes], { type }),
    blob_id: crypto.randomUUID(),
  };
}
