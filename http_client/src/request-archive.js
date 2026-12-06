export const ARCHIVE_KEY = 'json5-http-client.archived-requests';

export function readArchive() {
  const entries = JSON.parse(localStorage.getItem(ARCHIVE_KEY) ?? '[]');
  if (!Array.isArray(entries)) throw new Error('Invalid archived requests storage');
  return entries;
}

export function archiveRequest(request, replaceId) {
  const entries = readArchive();
  const archived_at = new Date().toISOString();
  if (typeof replaceId === 'string' && replaceId.length > 0) {
    const index = entries.findIndex(entry => entry.id === replaceId);
    if (index !== -1) {
      entries.splice(index, 1);
      entries.push({ id: replaceId, archived_at, request });
      localStorage.setItem(ARCHIVE_KEY, JSON.stringify(entries));
      return replaceId;
    }
  }
  const id = crypto.randomUUID();
  entries.push({ id, archived_at, request });
  localStorage.setItem(ARCHIVE_KEY, JSON.stringify(entries));
  return id;
}

export function listArchivedRequests() {
  return readArchive().reverse().map(({ id, request }) => ({
    id, method: request.method, url: request.url,
    ...(request.name != null && { name: request.name }),
    ...(Array.isArray(request.tags) && request.tags.length > 0 && { tags: request.tags }),
    ...(request.created_at != null && { created_at: request.created_at }),
    ...(request.last_run_at != null && { last_run_at: request.last_run_at }),
  }));
}

export function readArchivedRequest(id) {
  const entry = readArchive().find(entry => entry.id === id);
  if (!entry) throw new Error('This request is no longer in the archive.');
  return entry.request;
}

export function readArchivedPreview(id) {
  return requestPreview(readArchivedRequest(id));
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

export function removeArchivedRequest(id) {
  const entries = readArchive().filter(entry => entry.id !== id);
  localStorage.setItem(ARCHIVE_KEY, JSON.stringify(entries));
}

export async function serializeBinaryFile(file) {
  const data = await new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result);
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });
  return { name: file.name, type: file.type, last_modified: file.lastModified, data };
}

export function restoreBinaryFile(body) {
  // Earlier versions used an empty string when no binary file was selected.
  if (body === '' || body == null) return undefined;
  if (typeof body?.name !== 'string' || typeof body.data !== 'string') {
    throw new Error('The archived attachment is invalid.');
  }
  const data = /^data:[^,]*;base64,([\s\S]*)$/.exec(body.data)?.[1];
  if (data === undefined) throw new Error('The archived attachment is invalid.');
  const bytes = Uint8Array.from(atob(data), char => char.charCodeAt(0));
  return new File([bytes], body.name, { type: body.type, lastModified: body.last_modified });
}
