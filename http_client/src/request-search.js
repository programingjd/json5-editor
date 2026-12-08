function matcher({ mode, value, case_sensitive }, label) {
  if (mode !== 'regex') {
    const normalize = text => case_sensitive ? text : text.toLowerCase();
    const expected = normalize(value);
    return mode === 'exact' ? text => normalize(text) === expected
      : text => normalize(text).includes(expected);
  }
  try {
    const pattern = new RegExp(value, case_sensitive ? 'u' : 'iu');
    return text => pattern.test(text);
  } catch {
    throw new Error(`Invalid regular expression for ${label}.`);
  }
}

function searchedUrl(raw, { include_query, path_only }) {
  const url = URL.parse(raw) ?? URL.parse(`http://${raw}`);
  if (!url || !['http:', 'https:'].includes(url.protocol)) {
    if (path_only) return '';
    return include_query ? raw.split('#', 1)[0] : raw.split(/[?#]/, 1)[0];
  }
  if (path_only) return url.pathname + (include_query ? url.search : '');
  const withoutFragment = raw.split('#', 1)[0];
  return include_query ? withoutFragment : withoutFragment.split('?', 1)[0];
}

function headerRows(headers) {
  if (typeof headers !== 'string') return (headers?.rows ?? []).filter(({ enabled = true }) => enabled);
  return headers.split(/\r?\n/).filter(line => line.trim()).map(line => {
    const colon = line.indexOf(':');
    return colon < 0 ? { name: line.trim(), value: '' }
      : { name: line.slice(0, colon).trim(), value: line.slice(colon + 1).trim() };
  });
}

const defaultMime = {
  json: 'application/json', text: 'text/plain', binary: 'application/octet-stream',
  url_encoded: 'application/x-www-form-urlencoded', multi_part: 'multipart/form-data',
};
const mediaType = value => (value ?? '').split(';', 1)[0].trim().toLowerCase();

const dayMs = 86_400_000;

function dateRange(range, label) {
  if (!range?.from && !range?.through) return null;
  const parse = (value, bound) => {
    if (!value) return null;
    const ms = Date.parse(`${value}T00:00:00Z`);
    if (!/^\d{4}-\d{2}-\d{2}$/.test(value) || !Number.isFinite(ms)
      || new Date(ms).toISOString().slice(0, 10) !== value) {
      throw new Error(`Enter a valid ${label} ${bound} date in YYYY-MM-DD format.`);
    }
    return ms / dayMs;
  };
  const from = parse(range.from, 'start') ?? -Infinity;
  const through = parse(range.through, 'end') ?? Infinity;
  if (from > through) throw new Error(`The ${label} start date must be on or before the end date.`);
  return timestamp => {
    const epoch = typeof timestamp === 'number' ? timestamp : timestamp?.epoch_ms;
    if (!Number.isFinite(epoch) || Math.abs(epoch) > 8_640_000_000_000_000) return false;
    // Use the same recorded local date that appears in the result row.
    const offset = timestamp?.utc_offset_minutes ?? -new Date(epoch).getTimezoneOffset();
    const day = Math.floor((epoch + offset * 60_000) / dayMs);
    return day >= from && day <= through;
  };
}

export function compileRequestSearch(query) {
  const name = query.name && matcher(query.name, 'name');
  const tags = (query.tags ?? [])
    .map(tag => tag?.trim().toLowerCase())
    .filter(Boolean);
  const created = dateRange(query.created, 'creation');
  const lastSent = dateRange(query.last_sent, 'last sent');
  const url = query.url && matcher(query.url, 'URL');
  const headers = query.headers.map(({ name, value }) => ({
    name: name.trim().toLowerCase(),
    match: value && matcher(value, `header ${name}`),
  }));
  const { kind, mime } = query.body;
  const bodyMatchers = kind === 'empty' ? []
    : query.body.conditions.map(condition => matcher(condition, 'body content'));
  const mimeFilter = kind === 'mime' ? mediaType(mime) : '';
  if (kind === 'mime' && !mimeFilter) throw new Error('Enter a MIME type.');
  return record => {
    if (name && !name(record.name)) return false;
    if (tags.length) {
      const recordTags = (record.tags ?? [])
        .map(tag => tag?.name?.trim().toLowerCase())
        .filter(Boolean);
      if (!tags.every(wanted => recordTags.includes(wanted))) return false;
    }
    if (created && !created(record.dates.created_at)) return false;
    if (lastSent && !lastSent(record.dates.last_run_at)) return false;
    if (url && !url(searchedUrl(record.url, query.url))) return false;
    const rows = headerRows(record.headers);
    const headerName = row => row.name.trim().toLowerCase();
    if (!headers.every(({ name, match }) =>
      rows.some(row => headerName(row) === name && (!match || match(row.value.trim()))))) return false;
    if (kind === 'any' && bodyMatchers.length === 0) return true;
    if (record.incompleteBody) return false;
    const body = record.body();
    const empty = body == null
      || body === ''
      || (typeof body !== 'string'
        && (typeof Blob !== 'undefined' && body.blob instanceof Blob
          ? body.blob.size === 0
          : body.data?.endsWith(',')));
    if (kind === 'empty') return empty;
    const contentType = mediaType(rows.find(row => headerName(row) === 'content-type')?.value)
      || mediaType(body?.type) || defaultMime[record.bodyFormat];
    if (mimeFilter && mimeFilter !== contentType) return false;
    return bodyMatchers.length === 0 || (!empty && typeof body === 'string'
      && bodyMatchers.every(match => match(body)));
  };
}

export function searchRequests(query, active, closed, archived) {
  const matches = compileRequestSearch(query);
  const sources = query.sources ?? { open: true, history: true, archive: true };
  const activeUuids = new Set(
    sources.open ? active.map(tab => tab.uuid).filter(Boolean) : [],
  );
  const visibleClosed = sources.history
    ? closed.filter(tab => {
      if (typeof tab.close_token === 'string' && tab.close_token.length > 0 && tab.close_failed !== true) return false;
      const uuid = tab.uuid ?? tab.history_id;
      return !uuid || !activeUuids.has(uuid);
    })
    : [];
  const list = [];
  const historyRows = [
    ...(sources.open ? active.map(tab => ({ tab, open: true })) : []),
    ...visibleClosed.map(tab => ({ tab, open: false })),
  ];
  for (const { tab, open } of historyRows) {
    const request = tab.request;
    const name = tab.name ?? (tab.id === 0 ? 'Request' : `Request ${tab.id + 1}`);
    const body = () => ({
      json: tab.json_body, binary: tab.attachment, text: request.text,
      url_encoded: request.url_encoded, multi_part: request.multipart,
    })[request.body_format];
    if (matches({
      name,
      tags: request.tags,
      url: request.url,
      headers: request.headers,
      body,
      bodyFormat: request.body_format,
      incompleteBody: tab.incomplete_body === true || tab.incomplete_close === true || tab.close_failed === true,
      dates: request,
    })) {
      list.push(summary(
        `history:${tab.history_id ?? tab.id}`,
        name,
        request,
        tab.archive_id,
        open,
        open ? undefined : tab.revision,
      ));
    }
  }
  for (const { id, revision, request } of sources.archive ? archived : []) {
    const name = request.name ?? 'Request';
    if (matches({ name, tags: request.tags, url: request.url, headers: request.headers, body: () => request.body,
      bodyFormat: request.body_format, dates: request })) {
      list.push(summary(`archive:${id}`, name, request, id, false, revision));
    }
  }
  return list;
}

function summary(id, name, request, archiveId, open = false, revision = undefined) {
  const { method, url, created_at, last_run_at, tags } = request;
  return {
    id, name, method, url, created_at, last_run_at,
    ...(revision != null && { revision }),
    ...(open && { open: true }),
    ...(archiveId != null && { archive_id: archiveId }),
    ...(Array.isArray(tags) && tags.length > 0 && { tags }),
  };
}
