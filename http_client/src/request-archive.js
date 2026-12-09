import { STORE_ARCHIVE, STORE_HISTORY } from './request-db.js';

const BASE64_DATA_URL_RE = /^data:([^,]*);base64,([\s\S]*)$/;
const BASE64_CHUNK_BYTES = 0x8000;
const MISSING_ERROR = 'This request is no longer in the archive.';
const CHANGED_ERROR = 'This archived request was changed or replaced. Reload and try again.';

export function sortArchiveEntries(entries) {
  return [...entries].sort((a, b) => {
    const orderA = Number.isFinite(a?.order) ? a.order : Number.MAX_SAFE_INTEGER;
    const orderB = Number.isFinite(b?.order) ? b.order : Number.MAX_SAFE_INTEGER;
    return orderA - orderB
      || String(a?.archived_at ?? '').localeCompare(String(b?.archived_at ?? ''))
      || String(a?.id ?? '').localeCompare(String(b?.id ?? ''));
  });
}

function checkRevision(entry, expectedRevision) {
  if (!entry) throw new Error(MISSING_ERROR);
  if (expectedRevision !== undefined && (entry.revision ?? '') !== expectedRevision) {
    throw new Error(CHANGED_ERROR);
  }
  return entry;
}

export async function readArchive(db) {
  return db.runTransaction([STORE_ARCHIVE], 'readonly', async stores =>
    sortArchiveEntries(await stores.archive.getAll()));
}

export async function archiveRequest(db, request, replaceId, expectedRevision = undefined) {
  const archived_at = new Date().toISOString();
  const revision = crypto.randomUUID();
  return db.runTransaction([STORE_ARCHIVE], 'readwrite', async stores => {
    const entries = await stores.archive.getAll();
    const order = 1 + entries.reduce((max, entry) => Math.max(max, Number.isFinite(entry?.order) ? entry.order : 0), 0);
    const index = typeof replaceId === 'string' && replaceId.length > 0
      ? entries.findIndex(entry => entry.id === replaceId)
      : -1;
    if (index !== -1) checkRevision(entries[index], expectedRevision);
    else if (replaceId && expectedRevision !== undefined) throw new Error(MISSING_ERROR);
    const id = index !== -1 ? replaceId : crypto.randomUUID();
    const saved = { id, archived_at, revision, order, request };
    await stores.archive.put(saved);
    if (index !== -1) entries.splice(index, 1);
    entries.push(saved);
    return { id, entries: sortArchiveEntries(entries) };
  });
}

export function listArchivedRequestsFromEntries(entries) {
  return sortArchiveEntries(entries).reverse().map(({ id, revision, request }) => ({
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

export function readArchivedPreviewFromEntries(entries, id, expectedRevision = undefined) {
  return requestPreview(checkRevision(entries.find(item => item.id === id), expectedRevision).request);
}

export async function readArchivedRequest(db, id, expectedRevision = undefined) {
  const entry = await db.runTransaction([STORE_ARCHIVE], 'readonly', stores => stores.archive.get(id));
  return checkRevision(entry, expectedRevision).request;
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

// Deletes an archived request and unlinks history rows from it in the same transaction.
export async function removeArchivedRequest(db, id, expectedRevision = undefined) {
  return db.runTransaction([STORE_ARCHIVE, STORE_HISTORY], 'readwrite', async stores => {
    const entry = await stores.archive.get(id);
    if (entry || expectedRevision !== undefined) {
      checkRevision(entry, expectedRevision);
      await stores.archive.delete(id);
    }
    const [archive, history] = await Promise.all([stores.archive.getAll(), stores.history.getAll()]);
    for (const [index, item] of history.entries()) {
      if (!entry || item?.archive_id !== id) continue;
      const { archive_id: _archiveId, ...rest } = item;
      history[index] = { ...rest, revision: crypto.randomUUID() };
      await stores.history.put(history[index]);
    }
    return { archive: sortArchiveEntries(archive), history };
  });
}

// Clears all archived requests and unlinks history rows from them in the same transaction.
export async function clearArchive(db) {
  return db.runTransaction([STORE_ARCHIVE, STORE_HISTORY], 'readwrite', async stores => {
    await stores.archive.clear();
    const history = await stores.history.getAll();
    for (const [index, item] of history.entries()) {
      if (item?.archive_id == null) continue;
      const { archive_id: _archiveId, ...rest } = item;
      history[index] = { ...rest, revision: crypto.randomUUID() };
      await stores.history.put(history[index]);
    }
    return { archive: [], history };
  });
}

export async function serializeBinaryFile(file) {
  const type = file.type ?? '';
  return {
    name: file.name,
    type,
    last_modified: Number.isFinite(file.lastModified) ? file.lastModified : 0,
    blob: new Blob([await file.arrayBuffer()], { type }),
    blob_id: crypto.randomUUID(),
  };
}

const lastModified = attachment => (Number.isFinite(attachment.last_modified) ? attachment.last_modified : 0);
const hasBlob = attachment => typeof Blob !== 'undefined' && attachment.blob instanceof Blob;

function decodeDataUrl(attachment) {
  const match = typeof attachment.data === 'string' ? BASE64_DATA_URL_RE.exec(attachment.data) : null;
  if (!match) throw new Error('The archived attachment is invalid.');
  return { mediaType: match[1], bytes: Uint8Array.from(atob(match[2]), char => char.charCodeAt(0)) };
}

function checkAttachmentName(attachment, message) {
  if (typeof attachment?.name !== 'string') throw new Error(message);
}

export function restoreBinaryFile(body) {
  if (body === '' || body == null) return undefined;
  checkAttachmentName(body, 'The archived attachment is invalid.');
  if (hasBlob(body)) {
    return new File([body.blob], body.name, { type: body.type ?? body.blob.type ?? '', lastModified: lastModified(body) });
  }
  return new File([decodeDataUrl(body).bytes], body.name, { type: body.type, lastModified: body.last_modified });
}

export async function attachmentToDataUrl(stored) {
  if (stored === '' || stored == null) return '';
  checkAttachmentName(stored, 'The saved attachment is invalid.');
  const exported = data => ({ name: stored.name, type: data.type, last_modified: lastModified(stored), data: data.url });
  if (typeof stored.data === 'string') {
    return exported({ type: typeof stored.type === 'string' ? stored.type : '', url: stored.data });
  }
  if (!hasBlob(stored)) throw new Error('The saved attachment is invalid.');
  const bytes = new Uint8Array(await stored.blob.arrayBuffer());
  let binary = '';
  for (let offset = 0; offset < bytes.length; offset += BASE64_CHUNK_BYTES) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + BASE64_CHUNK_BYTES));
  }
  const type = typeof stored.type === 'string' && stored.type ? stored.type : (stored.blob.type || '');
  return exported({ type, url: `data:${type};base64,${btoa(binary)}` });
}

export function dataUrlToStoredAttachment(attachment) {
  if (attachment === '' || attachment == null) return '';
  checkAttachmentName(attachment, 'The archived attachment is invalid.');
  if (hasBlob(attachment)) {
    return {
      name: attachment.name,
      type: typeof attachment.type === 'string' ? attachment.type : (attachment.blob.type || ''),
      last_modified: lastModified(attachment),
      blob: attachment.blob,
      blob_id: attachment.blob_id ?? crypto.randomUUID(),
    };
  }
  const { mediaType, bytes } = decodeDataUrl(attachment);
  const type = typeof attachment.type === 'string' && attachment.type ? attachment.type : mediaType;
  return {
    name: attachment.name,
    type,
    last_modified: lastModified(attachment),
    blob: new Blob([bytes], { type }),
    blob_id: crypto.randomUUID(),
  };
}
