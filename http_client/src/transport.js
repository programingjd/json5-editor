const MIME_EXTENSIONS = {
  'image/png': 'png',
  'image/jpeg': 'jpg',
  'image/gif': 'gif',
  'image/webp': 'webp',
  'image/svg+xml': 'svg',
  'application/pdf': 'pdf',
  'application/json': 'json',
  'text/plain': 'txt',
  'text/html': 'html',
};

export function extractBinaryFile(dataTransfer, source = 'pasted') {
  if (!dataTransfer) return undefined;
  let file = dataTransfer.files?.[0];
  if (!file && dataTransfer.items) {
    for (const item of dataTransfer.items) {
      if (item.kind === 'file') {
        file = item.getAsFile();
        if (file) break;
      }
    }
  }
  if (file) {
    const pastedImage = source === 'pasted'
      && file.type.startsWith('image/')
      && (!file.name || /^image\.[a-z0-9]+$/i.test(file.name));
    if (pastedImage) {
      return new File([file], 'pasted image', {
        type: file.type,
        lastModified: file.lastModified || Date.now(),
      });
    }
    if (file.name) return file;
    const ext = MIME_EXTENSIONS[file.type] ?? 'bin';
    return new File([file], `${source}.${ext}`, {
      type: file.type || 'application/octet-stream',
      lastModified: file.lastModified || Date.now(),
    });
  }
  const text = dataTransfer.getData?.('text/plain');
  if (text) return new File([text], `${source} text`, { type: 'text/plain' });
  return undefined;
}

export function prepareRequestBody(format, text, binaryFile) {
  if (format === 'no_body') return undefined;
  if (format === 'text') return text;
  if (format === 'binary') return binaryFile ?? new Blob([]);
  const entries = [];
  for (const line of text.split(/\r?\n/)) {
    if (!line.trim()) continue;
    const equals = line.indexOf('=');
    if (equals < 1 || !line.slice(0, equals).trim()) {
      throw new Error('Enter one name=value pair per line in the request body');
    }
    entries.push([line.slice(0, equals).trim(), line.slice(equals + 1)]);
  }
  if (format === 'url_encoded') return new URLSearchParams(entries);
  if (format === 'multi_part') {
    const body = new FormData();
    for (const [name, value] of entries) body.append(name, value);
    return body;
  }
  throw new Error(`Unsupported request body format: ${format}`);
}

const SNIFF_BYTES = 512;
// Control bytes that never appear in text (the WHATWG MIME Sniffing "binary data bytes").
const isBinaryByte = byte => byte <= 0x08 || byte === 0x0b || (byte >= 0x0e && byte <= 0x1a)
  || (byte >= 0x1c && byte <= 0x1f);
const isJsonWhitespace = byte => byte === 0x20 || byte === 0x09 || byte === 0x0a || byte === 0x0d;
const strictUtf8 = new TextDecoder('utf-8', { fatal: true });

/**
 * Classifies a response body sent without a Content-Type. Only a body that starts with `{` or `[`
 * (after an optional BOM and whitespace) is JSON. Otherwise UTF-8 text is text, and a body with
 * control bytes at its start or invalid UTF-8 is binary. Returns the decoded text unless binary.
 */
export function sniffResponseFormat(buffer) {
  const bytes = buffer instanceof Uint8Array ? buffer : new Uint8Array(buffer);
  const bom = bytes[0] === 0xef && bytes[1] === 0xbb && bytes[2] === 0xbf ? 3 : 0;
  const head = bytes.subarray(bom, bom + SNIFF_BYTES);
  if (head.some(isBinaryByte)) return { format: 'binary' };
  let text;
  try {
    text = strictUtf8.decode(bytes);
  } catch {
    return { format: 'binary' };
  }
  const first = head.find(byte => !isJsonWhitespace(byte));
  return { format: first === 0x7b || first === 0x5b ? 'json' : 'text', text };
}

export function isHtmlResponse(headers) {
  const value = headers?.find(([name]) => name.toLowerCase() === 'content-type')?.[1] ?? '';
  const mime = value.split(';', 1)[0].trim().toLowerCase();
  return mime === 'text/html' || mime === 'application/xhtml+xml';
}

/**
 * A transport accepts a request with method, URL (including query), headers, body,
 * timeout_ms (zero disables the timeout), and follow_redirects.
 * It resolves to the status, timing, size, headers and body or rejects on failure.
 */
export function createPreviewTransport(response) {
  return {
    async send(request) {
      const url = URL.parse(request.url);
      if (!['http:', 'https:'].includes(url?.protocol)) {
        throw new Error('Enter an HTTP or HTTPS URL');
      }
      return response;
    },
  };
}
