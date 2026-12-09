import { sniffResponseFormat } from '../../../http_client/src/transport.js';

const HOP_BY_HOP_HEADERS = new Set([
  'connection',
  'content-length',
  'keep-alive',
  'proxy-authenticate',
  'proxy-authorization',
  'proxy-connection',
  'te',
  'trailer',
  'transfer-encoding',
  'upgrade',
]);

// Fetch drops or controls these headers; the extension injects/removes them via DNR or webRequest.
const FORBIDDEN_FETCH_HEADERS = new Set([
  'accept-charset',
  'accept-encoding',
  'access-control-request-headers',
  'access-control-request-method',
  'connection',
  'content-length',
  'cookie',
  'cookie2',
  'date',
  'dnt',
  'expect',
  'host',
  'keep-alive',
  'origin',
  'referer',
  'set-cookie',
  'te',
  'trailer',
  'transfer-encoding',
  'upgrade',
  'via',
  'user-agent',
]);

const SAFE_DNR_HEADERS = new Set([
  'origin',
  'cookie',
  'referer',
  'user-agent',
  'accept-encoding',
  'accept-charset',
  'dnt',
]);

const DNR_REQUEST_METHODS = new Set([
  'delete',
  'get',
  'head',
  'options',
  'patch',
  'post',
  'put',
]);

const STATUS_TEXTS = new Map([
  [100, 'Continue'],
  [101, 'Switching Protocols'],
  [200, 'OK'],
  [201, 'Created'],
  [202, 'Accepted'],
  [204, 'No Content'],
  [206, 'Partial Content'],
  [300, 'Multiple Choices'],
  [301, 'Moved Permanently'],
  [302, 'Found'],
  [303, 'See Other'],
  [304, 'Not Modified'],
  [307, 'Temporary Redirect'],
  [308, 'Permanent Redirect'],
  [400, 'Bad Request'],
  [401, 'Unauthorized'],
  [403, 'Forbidden'],
  [404, 'Not Found'],
  [405, 'Method Not Allowed'],
  [408, 'Request Timeout'],
  [409, 'Conflict'],
  [410, 'Gone'],
  [413, 'Payload Too Large'],
  [415, 'Unsupported Media Type'],
  [422, 'Unprocessable Content'],
  [429, 'Too Many Requests'],
  [500, 'Internal Server Error'],
  [502, 'Bad Gateway'],
  [503, 'Service Unavailable'],
  [504, 'Gateway Timeout'],
]);

const MARKER_HEADER = 'X-Gpui-Http-Client-Id';
const TEXT_DECODER = new TextDecoder();
const TEXT_ENCODER = new TextEncoder();
const HEADER_TOKEN_RE = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
const REDIRECT_STATUSES = new Set([301, 302, 303, 307, 308]);
const MAX_REDIRECTS = 10;
const MAX_TIMEOUT_MS = 999_000;

function isForbiddenFetchHeader(lower) {
  return FORBIDDEN_FETCH_HEADERS.has(lower) || lower.startsWith('proxy-') || lower.startsWith('sec-');
}

function encodeBase64Utf8(value) {
  const bytes = TEXT_ENCODER.encode(value);
  let binary = '';
  for (let i = 0; i < bytes.length; i += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  }
  return btoa(binary);
}

function safeDecodeComponent(value) {
  try {
    return decodeURIComponent(value);
  } catch {
    return value;
  }
}

export function canonicalStatusText(status) {
  return STATUS_TEXTS.get(status) ?? '';
}

export function statusTextFromLine(statusLine) {
  if (typeof statusLine !== 'string') return '';
  const match = /^HTTP\/\S+\s+\d{3}(?:\s+(.*))?$/i.exec(statusLine.trim());
  return match?.[1]?.trim() ?? '';
}

// Bodies without a MIME type are classified from their bytes by sniffResponseFormat instead.
export function classifyResponseFormat(mimeType) {
  const mime = String(mimeType ?? '').split(';', 1)[0].trim().toLowerCase();
  if (mime.startsWith('text/') || /(?:\/|\+)xml$/.test(mime) || mime === 'application/javascript') {
    return 'text';
  }
  if (/(?:\/|\+)json5?$/.test(mime)) {
    return 'json';
  }
  return 'binary';
}

export function parseRequestHeaders(lines = '') {
  const parsed = [];
  for (const rawLine of String(lines ?? '').split(/\r?\n/)) {
    if (!rawLine.trim()) continue;
    const colon = rawLine.indexOf(':');
    if (colon < 0) throw new Error('Expected an HTTP header name and value');
    const name = rawLine.slice(0, colon).trim();
    if (!name || !HEADER_TOKEN_RE.test(name)) {
      throw new Error('Invalid HTTP header name');
    }
    const value = rawLine.slice(colon + 1).trim();
    if (/[\r\n\0]/.test(value)) {
      throw new Error(`Invalid value for HTTP header ${name}`);
    }
    parsed.push({ name, lower: name.toLowerCase(), value });
  }

  const connectionHeaders = new Set(HOP_BY_HOP_HEADERS);
  for (const header of parsed) {
    if (header.lower !== 'connection') continue;
    for (const token of header.value.split(',')) {
      const name = token.trim().toLowerCase();
      if (name) connectionHeaders.add(name);
    }
  }
  return parsed.filter(header => !connectionHeaders.has(header.lower));
}

function withMultipartContentType(headers, contentType) {
  let replaced = false;
  const next = headers.map(header => {
    if (header.lower === 'content-type' && /^multipart\/form-data$/i.test(header.value.trim())) {
      replaced = true;
      return { ...header, value: contentType };
    }
    return header;
  });
  if (!replaced && !headers.some(header => header.lower === 'content-type')) {
    next.push({ name: 'Content-Type', lower: 'content-type', value: contentType });
  }
  return next;
}

export function buildDnrUrlFilter(hopUrl) {
  const special = hopUrl.search(/[|*^]/);
  if (special === -1) return `|${hopUrl}|`;
  return `|${hopUrl.slice(0, special)}`;
}

function dnrRequestMethod(method) {
  const lower = method.toLowerCase();
  return DNR_REQUEST_METHODS.has(lower) ? lower : 'other';
}

function parseHttpUrl(rawUrl) {
  let parsed;
  try {
    parsed = new URL(String(rawUrl ?? '').trim());
  } catch {
    return null;
  }
  if (!['http:', 'https:'].includes(parsed.protocol) || !parsed.hostname) {
    return null;
  }
  return parsed;
}

function groupDnrHeaderOverrides(overriddenHeaders) {
  const explicitOrigin = overriddenHeaders.some(header => header.lower === 'origin');
  const grouped = new Map();
  for (const header of overriddenHeaders) {
    if (header.lower === 'host') continue;
    const entry = grouped.get(header.lower);
    if (entry) {
      entry.values.push(header.value);
    } else {
      grouped.set(header.lower, { header: header.name, values: [header.value] });
    }
  }
  const rules = [];
  if (!explicitOrigin) {
    rules.push({ header: 'Origin', operation: 'remove' });
  }
  for (const [lower, entry] of grouped) {
    const separator = lower === 'cookie' ? '; ' : ', ';
    rules.push({ header: entry.header, operation: 'set', value: entry.values.join(separator) });
  }
  return rules;
}

function decodeBodyText(bytes, contentType) {
  const charset = /;\s*charset\s*=\s*"?([^";\s]+)/i.exec(contentType)?.[1];
  let decoder = TEXT_DECODER;
  if (charset) {
    try {
      decoder = new TextDecoder(charset);
    } catch {
      // Fall back to UTF-8 for unknown encodings.
    }
  }
  return decoder.decode(bytes);
}

function timelineError(message, timeline, cause) {
  const error = new Error(message, cause ? { cause } : undefined);
  error.timeline = timeline;
  return error;
}

function stripCrossOriginHeaders(headers) {
  const stripped = new Set(['authorization', 'cookie', 'host', 'referer', 'origin']);
  return headers.filter(header => !stripped.has(header.lower));
}

function stripGetBodyHeaders(headers) {
  const stripped = new Set(['content-type', 'content-encoding', 'content-language', 'content-location']);
  return headers.filter(header => !stripped.has(header.lower));
}

function permissionOriginsFor(url) {
  const origins = ['http://*/*', 'https://*/*'];
  return { broad: origins, specific: [`${url.origin}/*`] };
}

export function createExtensionTransport({
  fetchImpl = (...args) => globalThis.fetch(...args),
  extension = globalThis.browser ?? globalThis.chrome,
  locationOrigin = globalThis.location?.origin ?? '',
  now = () => performance.now(),
  randomId = () => crypto.randomUUID(),
} = {}) {
  const manifestPermissions = extension?.runtime?.getManifest?.()?.permissions ?? [];
  const blockingMode = manifestPermissions.includes('webRequestBlocking');
  let hasAllHostPermissions = !extension?.permissions?.contains;
  let currentTabId;
  let tabIdPromise;

  const loadTabId = () => {
    tabIdPromise ??= (async () => {
      try {
        const tab = await extension?.tabs?.getCurrent?.();
        if (Number.isInteger(tab?.id) && tab.id >= 0) currentTabId = tab.id;
      } catch {
        // Fall back to extension-origin matching when tab metadata is unavailable.
      }
      return currentTabId;
    })();
    return tabIdPromise;
  };
  void loadTabId();

  const refreshAllHostPermissions = async () => {
    if (!extension?.permissions?.contains) {
      hasAllHostPermissions = true;
      return true;
    }
    try {
      hasAllHostPermissions = Boolean(await extension.permissions.contains({ origins: ['http://*/*', 'https://*/*'] }));
    } catch {
      hasAllHostPermissions = false;
    }
    return hasAllHostPermissions;
  };
  void refreshAllHostPermissions();

  const onPermissionChange = () => {
    void refreshAllHostPermissions();
  };
  extension?.permissions?.onAdded?.addListener(onPermissionChange);
  extension?.permissions?.onRemoved?.addListener(onPermissionChange);

  const hopsByToken = new Map();
  const hopsByRequestId = new Map();
  const pendingByKey = new Map();
  const hopQueues = new Map();
  let ruleSeq = 0;

  const enqueueByKey = (key, task) => {
    const previous = hopQueues.get(key) ?? Promise.resolve();
    const current = previous.catch(() => {}).then(task);
    const tail = current.catch(() => {});
    hopQueues.set(key, tail);
    void tail.finally(() => {
      if (hopQueues.get(key) === tail) hopQueues.delete(key);
    });
    return current;
  };

  const nextRuleId = tabId => {
    ruleSeq = (ruleSeq % 999) + 1;
    const base = Number.isInteger(tabId) && tabId >= 0
      ? ((tabId % 2_000_000) + 1) * 1000
      : 2_001_000_000;
    return base + ruleSeq;
  };

  const applyCapture = (hop, details, { isRedirect = false } = {}) => {
    const responseHeaders = (details.responseHeaders ?? []).map(({ name, value }) => [name, value ?? '']);
    if (isRedirect && details.redirectUrl
        && !responseHeaders.some(([name]) => name.toLowerCase() === 'location')) {
      responseHeaders.push(['Location', details.redirectUrl]);
    }
    if (!hop.receivingRecorded) {
      hop.receivingRecorded = true;
      hop.timeline.push({ label: 'receiving response', elapsed_ms: now() - hop.start, side: 'response' });
    }
    const previous = hop.capture;
    hop.capture = {
      statusCode: details.statusCode || previous?.statusCode || 0,
      statusLine: details.statusLine || previous?.statusLine || '',
      responseHeaders: responseHeaders.length > 0 ? responseHeaders : (previous?.responseHeaders ?? []),
      redirectUrl: details.redirectUrl || previous?.redirectUrl || '',
    };
    if (isRedirect || hop.capture.responseHeaders.length > 0 || hop.capture.statusCode > 0) {
      hop.resolveCapture();
    }
  };

  const findHopForRequest = details => {
    const existing = hopsByRequestId.get(details.requestId);
    if (existing) return existing;
    if (Number.isInteger(currentTabId) && Number.isInteger(details.tabId)
        && details.tabId >= 0 && details.tabId !== currentTabId) {
      return undefined;
    }
    if (locationOrigin && details.initiator && details.initiator !== locationOrigin) {
      return undefined;
    }
    const queue = pendingByKey.get(`${(details.method ?? 'GET').toUpperCase()}:${details.url}`);
    const hop = queue?.shift();
    if (queue?.length === 0) {
      pendingByKey.delete(`${(details.method ?? 'GET').toUpperCase()}:${details.url}`);
    }
    if (hop) hopsByRequestId.set(details.requestId, hop);
    return hop;
  };

  const webRequest = extension?.webRequest;
  const listeners = [];
  const registerWebRequest = (event, handler, filter, extraInfoSpec) => {
    if (!event?.addListener) return;
    if (extraInfoSpec) {
      try {
        event.addListener(handler, filter, extraInfoSpec);
      } catch {
        const fallback = extraInfoSpec.filter(item => item !== 'extraHeaders');
        event.addListener(handler, filter, fallback);
      }
    } else {
      event.addListener(handler, filter);
    }
    listeners.push([event, handler]);
  };

  if (webRequest) {
    const filter = { urls: ['http://*/*', 'https://*/*'], types: ['xmlhttprequest'] };
    if (!blockingMode) {
      registerWebRequest(webRequest.onBeforeRequest, details => {
        findHopForRequest(details);
      }, filter);
    } else {
      registerWebRequest(webRequest.onBeforeSendHeaders, details => {
        let headers = details.requestHeaders ?? [];
        const marker = headers.find(header => header.name.toLowerCase() === MARKER_HEADER.toLowerCase());
        const hop = (marker ? hopsByToken.get(marker.value) : undefined) ?? hopsByRequestId.get(details.requestId);
        if (!hop) return;
        hopsByRequestId.set(details.requestId, hop);
        headers = headers.filter(header => header.name.toLowerCase() !== MARKER_HEADER.toLowerCase());
        if (!hop.explicitOrigin) {
          headers = headers.filter(header => header.name.toLowerCase() !== 'origin');
        }
        if (hop.overriddenHeaders.length > 0) {
          const overrideNames = new Set(hop.overriddenHeaders.map(header => header.lower));
          headers = headers.filter(header => !overrideNames.has(header.name.toLowerCase()));
          const cookieValues = [];
          for (const header of hop.overriddenHeaders) {
            if (header.lower === 'cookie') {
              cookieValues.push(header.value);
            } else {
              headers.push({ name: header.name, value: header.value });
            }
          }
          if (cookieValues.length > 0) {
            headers.push({ name: 'Cookie', value: cookieValues.join('; ') });
          }
        }
        return { requestHeaders: headers };
      }, filter, ['blocking', 'requestHeaders']);
    }

    registerWebRequest(webRequest.onSendHeaders, details => {
      const hop = hopsByRequestId.get(details.requestId);
      if (!hop || hop.sentRecorded) return;
      hop.sentRecorded = true;
      hop.timeline.push({ label: 'request sent', elapsed_ms: now() - hop.start, side: 'request' });
    }, filter);

    const responseSpec = blockingMode ? ['responseHeaders'] : ['responseHeaders', 'extraHeaders'];
    registerWebRequest(webRequest.onHeadersReceived, details => {
      const hop = hopsByRequestId.get(details.requestId);
      if (hop) applyCapture(hop, details, { isRedirect: false });
    }, filter, responseSpec);

    registerWebRequest(webRequest.onBeforeRedirect, details => {
      const hop = hopsByRequestId.get(details.requestId);
      if (hop) applyCapture(hop, details, { isRedirect: true });
    }, filter, responseSpec);

    registerWebRequest(webRequest.onCompleted, details => {
      const hop = hopsByRequestId.get(details.requestId);
      if (!hop) return;
      hop.resolveCapture();
      hopsByRequestId.delete(details.requestId);
    }, filter);

    registerWebRequest(webRequest.onErrorOccurred, details => {
      const hop = hopsByRequestId.get(details.requestId);
      if (!hop) return;
      hop.networkError = details.error;
      hop.resolveCapture();
      hopsByRequestId.delete(details.requestId);
    }, filter);
  }

  const installDnrRule = async (tabId, method, hopUrl, overriddenHeaders) => {
    const dnr = extension?.declarativeNetRequest;
    if (!dnr?.updateSessionRules) return null;
    const allRequestHeaders = groupDnrHeaderOverrides(overriddenHeaders);
    if (allRequestHeaders.length === 0) return null;
    const ruleId = nextRuleId(tabId);
    const condition = {
      urlFilter: buildDnrUrlFilter(hopUrl),
      requestMethods: [dnrRequestMethod(method)],
      resourceTypes: ['xmlhttprequest'],
    };
    if (Number.isInteger(tabId) && tabId >= 0) {
      condition.tabIds = [tabId];
    }
    if (extension?.runtime?.id) {
      condition.initiatorDomains = [extension.runtime.id];
    }
    const buildRule = requestHeaders => ({
      id: ruleId,
      priority: 1,
      action: { type: 'modifyHeaders', requestHeaders },
      condition,
    });
    try {
      await dnr.updateSessionRules({ removeRuleIds: [ruleId], addRules: [buildRule(allRequestHeaders)] });
      return ruleId;
    } catch {
      const safeHeaders = allRequestHeaders.filter(entry => SAFE_DNR_HEADERS.has(entry.header.toLowerCase()));
      if (safeHeaders.length === 0) return null;
      await dnr.updateSessionRules({ removeRuleIds: [ruleId], addRules: [buildRule(safeHeaders)] });
      return ruleId;
    }
  };

  const removeDnrRule = async ruleId => {
    if (ruleId == null || !extension?.declarativeNetRequest?.updateSessionRules) return;
    try {
      await extension.declarativeNetRequest.updateSessionRules({ removeRuleIds: [ruleId] });
    } catch {
      // Best-effort cleanup; background.js clears remaining session rules on tab removal.
    }
  };

  const executeHop = async ({ hopUrl, method, headers, body, start, timeline, signal }) => {
    const tabId = await loadTabId();
    const overriddenHeaders = headers.filter(header => isForbiddenFetchHeader(header.lower));
    const fetchHeaders = headers
      .filter(header => !isForbiddenFetchHeader(header.lower))
      .map(header => [header.name, header.value]);
    const explicitOrigin = overriddenHeaders.some(header => header.lower === 'origin');

    let resolveCapture;
    const capturePromise = new Promise(resolve => { resolveCapture = resolve; });
    const hop = {
      url: hopUrl,
      method: method.toUpperCase(),
      start,
      timeline,
      explicitOrigin,
      overriddenHeaders,
      capture: null,
      sentRecorded: false,
      receivingRecorded: false,
      networkError: undefined,
      resolved: false,
      resolveCapture() {
        if (!this.resolved) {
          this.resolved = true;
          resolveCapture();
        }
      },
      async waitForCapture(ms = 150) {
        if (this.resolved || !webRequest) return;
        let timer;
        await Promise.race([
          capturePromise,
          new Promise(resolve => { timer = setTimeout(resolve, ms); }),
        ]);
        clearTimeout(timer);
      },
    };

    const runFetch = async () => {
      timeline.push({ label: `sending ${method} request to ${hopUrl}`, elapsed_ms: now() - start, side: 'request' });
      const init = {
        method,
        headers: fetchHeaders,
        credentials: 'omit',
        cache: 'no-store',
        redirect: 'manual',
        signal,
      };
      if (body !== undefined) init.body = body;
      try {
        return await fetchImpl(hopUrl, init);
      } catch (error) {
        if (hop.networkError) error.networkError = hop.networkError;
        throw error;
      }
    };

    if (blockingMode) {
      const token = randomId();
      fetchHeaders.push([MARKER_HEADER, token]);
      hopsByToken.set(token, hop);
      try {
        const response = await runFetch();
        await hop.waitForCapture();
        return { response, hop };
      } finally {
        hopsByToken.delete(token);
        queueMicrotask(() => {
          for (const [reqId, tracked] of hopsByRequestId) {
            if (tracked === hop) hopsByRequestId.delete(reqId);
          }
        });
      }
    }

    const queueKey = `${method.toUpperCase()}:${hopUrl}`;
    return enqueueByKey(queueKey, async () => {
      const ruleId = await installDnrRule(tabId, method, hopUrl, overriddenHeaders);
      const queue = pendingByKey.get(queueKey) ?? [];
      queue.push(hop);
      pendingByKey.set(queueKey, queue);
      try {
        const response = await runFetch();
        await hop.waitForCapture();
        return { response, hop };
      } finally {
        await removeDnrRule(ruleId);
        const remaining = pendingByKey.get(queueKey);
        if (remaining) {
          const index = remaining.indexOf(hop);
          if (index !== -1) remaining.splice(index, 1);
          if (remaining.length === 0) pendingByKey.delete(queueKey);
        }
        queueMicrotask(() => {
          for (const [reqId, tracked] of hopsByRequestId) {
            if (tracked === hop) hopsByRequestId.delete(reqId);
          }
        });
      }
    });
  };

  return {
    prepareSend(request) {
      if (hasAllHostPermissions || !extension?.permissions?.request) return undefined;
      const url = parseHttpUrl(request.url);
      if (!url) return undefined;
      const { broad, specific } = permissionOriginsFor(url);
      const granted = extension.permissions.request({ origins: broad });
      return Promise.resolve(granted).catch(() => false).then(async ok => {
        if (ok) {
          hasAllHostPermissions = true;
          return;
        }
        const originGranted = await Promise.resolve(
          extension.permissions.request({ origins: specific }),
        ).catch(() => false);
        if (originGranted) return;
        const already = await extension.permissions.contains?.({ origins: specific }).catch(() => false);
        if (!already) {
          throw new Error(`Grant host access to ${url.origin} in the extension prompt to send this request`);
        }
      });
    },

    async send(request) {
      const initialUrl = parseHttpUrl(request.url);
      if (!initialUrl) throw new Error('Enter an HTTP or HTTPS URL');

      let method = String(request.method ?? 'GET').trim() || 'GET';
      if (!HEADER_TOKEN_RE.test(method)) throw new Error('Invalid HTTP method');
      if (method.toUpperCase() === 'CONNECT') throw new Error('CONNECT tunnels are unavailable');
      if (['TRACE', 'TRACK'].includes(method.toUpperCase())) {
        throw new Error(`${method.toUpperCase()} requests are blocked by the browser`);
      }

      let headers = parseRequestHeaders(request.headers);
      if (!headers.some(header => header.lower === 'authorization')
          && (initialUrl.username || initialUrl.password)) {
        const credentials = `${safeDecodeComponent(initialUrl.username)}:${safeDecodeComponent(initialUrl.password)}`;
        headers.push({
          name: 'Authorization',
          lower: 'authorization',
          value: `Basic ${encodeBase64Utf8(credentials)}`,
        });
      }
      initialUrl.username = '';
      initialUrl.password = '';
      initialUrl.hash = '';

      let body = request.body;
      if (body instanceof FormData) {
        const multipart = new Response(body);
        headers = withMultipartContentType(headers, multipart.headers.get('content-type'));
        body = await multipart.blob();
      } else if (body instanceof URLSearchParams) {
        body = body.toString();
        if (!headers.some(header => header.lower === 'content-type')) {
          headers.push({
            name: 'Content-Type',
            lower: 'content-type',
            value: 'application/x-www-form-urlencoded;charset=UTF-8',
          });
        }
      }

      const upperMethod = method.toUpperCase();
      if (upperMethod === 'GET' || upperMethod === 'HEAD') {
        const isEmpty = body === undefined || body === '' || (body instanceof Blob && body.size === 0);
        if (isEmpty) body = undefined;
        else throw new Error(`${upperMethod} requests cannot carry a body in fetch()`);
      }

      const start = now();
      const timeline = [];
      const timeoutMs = Number(request.timeout_ms) > 0
        ? Math.min(Number(request.timeout_ms), MAX_TIMEOUT_MS)
        : 0;
      const controller = timeoutMs > 0 ? new AbortController() : null;
      let timedOut = false;
      const timer = controller
        ? setTimeout(() => {
            timedOut = true;
            controller.abort();
          }, timeoutMs)
        : null;

      try {
        let currentUrl = initialUrl;
        let redirects = 0;
        let httpsUpgradeUrl;
        const originalHttpHost = currentUrl.protocol === 'http:' ? currentUrl.hostname : null;

        for (;;) {
          let result;
          try {
            result = await executeHop({
              hopUrl: currentUrl.href,
              method,
              headers,
              body,
              start,
              timeline,
              signal: controller?.signal,
            });
          } catch (error) {
            if (timedOut) {
              throw timelineError('The upstream request timed out', timeline, error);
            }
            const detail = error?.networkError;
            const message = detail ? `Upstream request failed: ${detail}` : (error?.message || 'Upstream request failed');
            throw timelineError(message, timeline, error);
          }

          const { response, hop } = result;
          if (!hop.sentRecorded) {
            timeline.push({ label: 'request sent', elapsed_ms: now() - start, side: 'request' });
          }
          if (!hop.receivingRecorded) {
            timeline.push({ label: 'receiving response', elapsed_ms: now() - start, side: 'response' });
          }

          const isOpaqueRedirect = response.type === 'opaqueredirect';
          const status = hop.capture?.statusCode || response.status;
          if (isOpaqueRedirect && !status) {
            throw timelineError(
              'Could not inspect redirect response. Check that extension host permissions are granted.',
              timeline,
            );
          }

          const rawHeaders = hop.capture?.responseHeaders?.length
            ? hop.capture.responseHeaders
            : Array.from(response.headers.entries());
          const statusText = statusTextFromLine(hop.capture?.statusLine)
            || response.statusText?.trim()
            || canonicalStatusText(status);

          const isRedirect = REDIRECT_STATUSES.has(status);
          const locationValue = rawHeaders.find(([name]) => name.toLowerCase() === 'location')?.[1]
            ?? hop.capture?.redirectUrl;
          let destination;
          if (isRedirect && locationValue) {
            try {
              destination = new URL(locationValue, currentUrl.href);
            } catch {
              destination = null;
            }
          }

          if (destination && !httpsUpgradeUrl && currentUrl.protocol === 'http:'
              && originalHttpHost && currentUrl.hostname === originalHttpHost
              && destination.protocol === 'https:' && destination.hostname === originalHttpHost) {
            httpsUpgradeUrl = destination.href;
          }

          if (isRedirect && destination && request.follow_redirects) {
            await response.body?.cancel?.().catch(() => {});
            if (redirects === MAX_REDIRECTS) {
              throw timelineError('Too many redirects', timeline);
            }
            if (!['http:', 'https:'].includes(destination.protocol)) {
              throw timelineError('Redirect requires an HTTP or HTTPS URL', timeline);
            }
            destination.hash = '';
            timeline.push({ label: `${status} response received`, elapsed_ms: now() - start, side: 'response' });
            redirects += 1;

            if (currentUrl.origin !== destination.origin) {
              headers = stripCrossOriginHeaders(headers);
            }
            const upper = method.toUpperCase();
            if (((status === 301 || status === 302) && upper === 'POST')
                || (status === 303 && upper !== 'GET' && upper !== 'HEAD')) {
              method = 'GET';
              body = undefined;
              headers = stripGetBodyHeaders(headers);
            }
            currentUrl = destination;
            continue;
          }

          const noBody = isOpaqueRedirect
            || method.toUpperCase() === 'HEAD'
            || status === 204
            || status === 304;
          let buffer;
          if (noBody) {
            await response.body?.cancel?.().catch(() => {});
            buffer = new ArrayBuffer(0);
          } else {
            try {
              buffer = await response.arrayBuffer();
            } catch (error) {
              if (timedOut) {
                throw timelineError('The upstream request timed out', timeline, error);
              }
              throw timelineError(error?.message || 'Could not read upstream response body', timeline, error);
            }
          }

          const elapsed = now() - start;
          timeline.push({ label: `${status} response received`, elapsed_ms: elapsed, side: 'response' });
          const contentType = rawHeaders.find(([name]) => name.toLowerCase() === 'content-type')?.[1] ?? '';
          const mime = contentType.split(';', 1)[0].trim().toLowerCase();
          const sniffed = mime ? null : sniffResponseFormat(buffer);
          const format = sniffed?.format ?? classifyResponseFormat(mime);

          return {
            status,
            status_text: statusText,
            url: currentUrl.href,
            headers: rawHeaders,
            timeline,
            elapsed_ms: Math.round(elapsed),
            ...(httpsUpgradeUrl ? { https_upgrade_url: httpsUpgradeUrl } : {}),
            bytes: buffer.byteLength,
            format,
            body: format === 'binary'
              ? new Blob([buffer], { type: mime || 'application/octet-stream' })
              : sniffed?.text ?? decodeBodyText(buffer, contentType),
          };
        }
      } finally {
        clearTimeout(timer);
      }
    },

    dispose() {
      for (const [event, handler] of listeners.splice(0)) {
        event.removeListener?.(handler);
      }
      extension?.permissions?.onAdded?.removeListener?.(onPermissionChange);
      extension?.permissions?.onRemoved?.removeListener?.(onPermissionChange);
      hopsByToken.clear();
      hopsByRequestId.clear();
      pendingByKey.clear();
    },
  };
}
