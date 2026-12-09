import assert from 'node:assert/strict';
import test from 'node:test';
import {
  buildDnrUrlFilter,
  canonicalStatusText,
  classifyResponseFormat,
  createExtensionTransport,
  parseRequestHeaders,
} from './transport.js';

function createFakeExtension({
  blocking = false,
  tabId = 7,
  runtimeId = 'ext-id-1234',
  initialAllHostPermissions = true,
  onFetchHeaders = () => ({ statusCode: 200, statusLine: 'HTTP/1.1 200 OK', responseHeaders: [] }),
  dnrReject = null,
} = {}) {
  const listeners = {
    onBeforeRequest: [],
    onBeforeSendHeaders: [],
    onSendHeaders: [],
    onHeadersReceived: [],
    onBeforeRedirect: [],
    onCompleted: [],
    onErrorOccurred: [],
    onAdded: [],
    onRemoved: [],
  };
  const sessionRules = [];
  const addedRuleHistory = [];
  const permissionRequests = [];
  let hasAll = initialAllHostPermissions;
  let nextReqId = 1;

  const makeEvent = list => ({
    addListener(fn) { list.push(fn); },
    removeListener(fn) {
      const idx = list.indexOf(fn);
      if (idx !== -1) list.splice(idx, 1);
    },
  });

  const extension = {
    runtime: {
      id: runtimeId,
      getManifest: () => ({
        permissions: blocking ? ['webRequest', 'webRequestBlocking'] : ['webRequest', 'declarativeNetRequestWithHostAccess'],
      }),
    },
    tabs: {
      getCurrent: async () => ({ id: tabId }),
    },
    permissions: {
      contains: async () => hasAll,
      request: async req => {
        permissionRequests.push(req);
        hasAll = true;
        return true;
      },
      onAdded: makeEvent(listeners.onAdded),
      onRemoved: makeEvent(listeners.onRemoved),
    },
    declarativeNetRequest: {
      updateSessionRules: async ({ removeRuleIds = [], addRules = [] }) => {
        for (const id of removeRuleIds) {
          const idx = sessionRules.findIndex(r => r.id === id);
          if (idx !== -1) sessionRules.splice(idx, 1);
        }
        if (dnrReject) {
          const maybeErr = dnrReject(addRules);
          if (maybeErr) throw maybeErr;
        }
        for (const rule of addRules) {
          sessionRules.push(structuredClone(rule));
          addedRuleHistory.push(structuredClone(rule));
        }
      },
    },
    webRequest: {
      onBeforeRequest: makeEvent(listeners.onBeforeRequest),
      onBeforeSendHeaders: makeEvent(listeners.onBeforeSendHeaders),
      onSendHeaders: makeEvent(listeners.onSendHeaders),
      onHeadersReceived: makeEvent(listeners.onHeadersReceived),
      onBeforeRedirect: makeEvent(listeners.onBeforeRedirect),
      onCompleted: makeEvent(listeners.onCompleted),
      onErrorOccurred: makeEvent(listeners.onErrorOccurred),
    },
  };

  let time = 100;
  const now = () => (time += 5);

  const fetchImpl = async (url, init) => {
    const requestId = `req-${nextReqId++}`;
    let wireHeaders = (init.headers ?? []).map(([name, value]) => ({ name, value }));
    if (!wireHeaders.some(h => h.name.toLowerCase() === 'origin')) {
      wireHeaders.push({ name: 'Origin', value: `chrome-extension://${runtimeId}` });
    }
    if (!blocking) {
      for (const fn of listeners.onBeforeRequest) {
        fn({ requestId, url, method: init.method, tabId, initiator: `chrome-extension://${runtimeId}` });
      }
      for (const rule of sessionRules) {
        const cond = rule.condition;
        const okMethod = !cond.requestMethods || cond.requestMethods.includes(init.method.toLowerCase()) || cond.requestMethods.includes('other');
        const filter = cond.urlFilter;
        const exact = filter.endsWith('|') && !filter.slice(1, -1).includes('|');
        const okUrl = exact ? url === filter.slice(1, -1) : url.startsWith(filter.slice(1));
        if (okMethod && okUrl) {
          for (const mod of rule.action.requestHeaders ?? []) {
            const lower = mod.header.toLowerCase();
            wireHeaders = wireHeaders.filter(h => h.name.toLowerCase() !== lower);
            if (mod.operation === 'set') wireHeaders.push({ name: mod.header, value: mod.value });
          }
        }
      }
    } else {
      for (const fn of listeners.onBeforeSendHeaders) {
        const res = fn({ requestId, url, method: init.method, tabId, requestHeaders: wireHeaders });
        if (res?.requestHeaders) wireHeaders = res.requestHeaders;
      }
    }
    for (const fn of listeners.onSendHeaders) fn({ requestId, url, method: init.method, tabId });

    const outcome = await onFetchHeaders({ url, init, wireHeaders, requestId });
    if (outcome.networkError) {
      for (const fn of listeners.onErrorOccurred) {
        fn({ requestId, url, error: outcome.networkError });
      }
      throw new TypeError('Failed to fetch');
    }

    const detail = {
      requestId,
      url,
      statusCode: outcome.statusCode,
      statusLine: outcome.statusLine ?? `HTTP/1.1 ${outcome.statusCode}`,
      responseHeaders: outcome.responseHeaders ?? [],
      redirectUrl: outcome.redirectUrl,
    };
    for (const fn of listeners.onHeadersReceived) fn(detail);
    if (outcome.redirectUrl || [301, 302, 303, 307, 308].includes(outcome.statusCode)) {
      for (const fn of listeners.onBeforeRedirect) fn(detail);
    }
    for (const fn of listeners.onCompleted) fn(detail);

    if (outcome.opaqueRedirect) {
      return {
        type: 'opaqueredirect',
        status: 0,
        statusText: '',
        headers: new Headers(),
        body: { cancel: async () => {} },
        arrayBuffer: async () => new ArrayBuffer(0),
      };
    }

    const fetchResHeaders = new Headers();
    for (const { name, value } of detail.responseHeaders) {
      if (!['set-cookie', 'set-cookie2'].includes(name.toLowerCase())) {
        fetchResHeaders.append(name, value);
      }
    }
    const payload = outcome.body instanceof Uint8Array
      ? outcome.body
      : new TextEncoder().encode(outcome.body ?? '');
    return {
      type: 'basic',
      status: outcome.statusCode,
      statusText: outcome.fetchStatusText ?? '',
      headers: fetchResHeaders,
      body: { cancel: async () => {} },
      arrayBuffer: async () => payload.buffer.slice(payload.byteOffset, payload.byteOffset + payload.byteLength),
    };
  };

  return { extension, fetchImpl, now, sessionRules, addedRuleHistory, permissionRequests, listeners };
}

test('parses headers, preserves connection-less headers, and strips hop-by-hop fields', () => {
  const headers = parseRequestHeaders([
    'Content-Type: application/json',
    'Connection: X-Temp, keep-alive',
    'X-Temp: drop',
    'Content-Length: 999',
    'Cookie: a=1',
    'X-Custom: ok',
  ].join('\n'));
  assert.deepEqual(headers.map(h => [h.name, h.value]), [
    ['Content-Type', 'application/json'],
    ['Cookie', 'a=1'],
    ['X-Custom', 'ok'],
  ]);
  assert.throws(() => parseRequestHeaders('MissingColon'), /Expected an HTTP header name/);
  assert.throws(() => parseRequestHeaders('Bad Name: v'), /Invalid HTTP header name/);
});

test('builds ASCII DNR filters and classifies MIME formats', () => {
  assert.equal(buildDnrUrlFilter('https://example.com/a?x=1'), '|https://example.com/a?x=1|');
  assert.equal(buildDnrUrlFilter('https://example.com/a?x=1|2'), '|https://example.com/a?x=1');
  assert.equal(classifyResponseFormat('application/problem+json; charset=utf-8'), 'json');
  assert.equal(classifyResponseFormat('application/json5'), 'json');
  assert.equal(classifyResponseFormat('text/plain'), 'text');
  assert.equal(classifyResponseFormat('image/png'), 'binary');
  assert.equal(canonicalStatusText(404), 'Not Found');
});

test('Chromium MV3 path sets DNR session rules, removes implicit Origin, reads Set-Cookie, and cleans up rules', async () => {
  let capturedWire;
  const fake = createFakeExtension({
    blocking: false,
    tabId: 12,
    onFetchHeaders: ({ wireHeaders, init }) => {
      capturedWire = wireHeaders;
      assert.equal(init.credentials, 'omit');
      assert.equal(init.redirect, 'manual');
      return {
        statusCode: 200,
        statusLine: '',
        responseHeaders: [
          { name: 'Content-Type', value: 'text/plain; charset=iso-8859-1' },
          { name: 'Set-Cookie', value: 'sid=abc; HttpOnly' },
          { name: 'Set-Cookie', value: 'prefs=1; Path=/' },
        ],
        body: new Uint8Array([0x63, 0x61, 0x66, 0xe9]),
      };
    },
  });
  const transport = createExtensionTransport({
    fetchImpl: fake.fetchImpl,
    extension: fake.extension,
    locationOrigin: 'chrome-extension://ext-id-1234',
    now: fake.now,
  });

  const response = await transport.send({
    method: 'MKCOL',
    url: 'https://user:p%40ss@api.example.com/v1#frag',
    headers: 'Cookie: c1=1\nCookie: c2=2\nUser-Agent: test-agent\nX-Api: ok',
    timeout_ms: 0,
    follow_redirects: true,
  });

  assert.equal(fake.sessionRules.length, 0);
  assert.equal(fake.addedRuleHistory.length, 1);
  assert.deepEqual(fake.addedRuleHistory[0].condition.tabIds, [12]);
  assert.deepEqual(fake.addedRuleHistory[0].condition.initiatorDomains, ['ext-id-1234']);
  assert.deepEqual(fake.addedRuleHistory[0].condition.requestMethods, ['other']);
  assert.equal(fake.addedRuleHistory[0].condition.urlFilter, '|https://api.example.com/v1|');
  assert.equal(capturedWire.some(h => h.name.toLowerCase() === 'origin'), false);
  assert.equal(capturedWire.find(h => h.name.toLowerCase() === 'cookie')?.value, 'c1=1; c2=2');
  assert.equal(capturedWire.find(h => h.name.toLowerCase() === 'user-agent')?.value, 'test-agent');
  assert.equal(capturedWire.find(h => h.name.toLowerCase() === 'authorization')?.value, `Basic ${btoa('user:p@ss')}`);
  assert.equal(response.url, 'https://api.example.com/v1');
  assert.equal(response.status_text, 'OK');
  assert.equal(response.format, 'text');
  assert.equal(response.body, 'café');
  assert.deepEqual(
    response.headers.filter(([n]) => n === 'Set-Cookie'),
    [['Set-Cookie', 'sid=abc; HttpOnly'], ['Set-Cookie', 'prefs=1; Path=/']],
  );
  transport.dispose();
});

test('Firefox MV3 blocking path strips marker, preserves explicit Origin, injects cookies, and requests permission when needed', async () => {
  let capturedWire;
  const fake = createFakeExtension({
    blocking: true,
    initialAllHostPermissions: false,
    onFetchHeaders: ({ wireHeaders }) => {
      capturedWire = wireHeaders;
      return {
        statusCode: 201,
        statusLine: 'HTTP/1.1 201 Created',
        responseHeaders: [{ name: 'Set-Cookie', value: 'ff=1' }],
        body: '{"created":true}',
      };
    },
  });
  const transport = createExtensionTransport({
    fetchImpl: fake.fetchImpl,
    extension: fake.extension,
    now: fake.now,
  });

  await transport.prepareSend({ url: 'https://ff.example/items' });
  assert.deepEqual(fake.permissionRequests, [{ origins: ['http://*/*', 'https://*/*'] }]);

  const form = new FormData();
  form.append('name', 'widget');
  const response = await transport.send({
    method: 'POST',
    url: 'https://ff.example/items',
    headers: 'Origin: https://custom.example\nCookie: token=xyz',
    body: form,
    timeout_ms: 0,
    follow_redirects: false,
  });

  assert.equal(capturedWire.some(h => h.name.toLowerCase() === 'x-gpui-http-client-id'), false);
  assert.equal(capturedWire.find(h => h.name === 'Origin')?.value, 'https://custom.example');
  assert.equal(capturedWire.find(h => h.name === 'Cookie')?.value, 'token=xyz');
  assert.match(capturedWire.find(h => h.name.toLowerCase() === 'content-type')?.value ?? '', /^multipart\/form-data; boundary=/);
  assert.equal(response.status, 201);
  assert.equal(response.format, 'json');
  assert.equal(response.headers.find(([n]) => n === 'Set-Cookie')?.[1], 'ff=1');
  transport.dispose();
});

test('handles opaqueredirect with follow_redirects disabled and manual cross-origin redirect chain', async () => {
  const requests = [];
  const fake = createFakeExtension({
    blocking: false,
    onFetchHeaders: ({ url, init, wireHeaders }) => {
      requests.push({ url, method: init.method, body: init.body, wireHeaders });
      if (url === 'http://one.example/start') {
        return {
          opaqueRedirect: true,
          statusCode: 302,
          statusLine: 'HTTP/1.1 302 Found',
          responseHeaders: [
            { name: 'Location', value: 'https://one.example/mid' },
            { name: 'Set-Cookie', value: 'r=1' },
          ],
          redirectUrl: 'https://one.example/mid',
        };
      }
      if (url === 'https://one.example/same') {
        return {
          opaqueRedirect: true,
          statusCode: 307,
          statusLine: 'HTTP/1.1 307 Temporary Redirect',
          responseHeaders: [{ name: 'Location', value: 'https://one.example/mid' }],
          redirectUrl: 'https://one.example/mid',
        };
      }
      if (url === 'https://one.example/mid') {
        return {
          opaqueRedirect: true,
          statusCode: 307,
          statusLine: 'HTTP/1.1 307 Temporary Redirect',
          responseHeaders: [{ name: 'Location', value: 'https://two.example/end' }],
          redirectUrl: 'https://two.example/end',
        };
      }
      return {
        statusCode: 200,
        statusLine: 'HTTP/1.1 200 OK',
        responseHeaders: [{ name: 'Content-Type', value: 'application/json' }],
        body: '{}',
      };
    },
  });
  const transport = createExtensionTransport({
    fetchImpl: fake.fetchImpl,
    extension: fake.extension,
    locationOrigin: 'chrome-extension://ext-id-1234',
    now: fake.now,
  });

  const stopped = await transport.send({
    method: 'POST',
    url: 'http://one.example/start',
    headers: 'Content-Type: text/plain',
    body: 'hello',
    timeout_ms: 0,
    follow_redirects: false,
  });
  assert.equal(stopped.status, 302);
  assert.equal(stopped.bytes, 0);
  assert.equal(stopped.https_upgrade_url, 'https://one.example/mid');
  assert.equal(stopped.headers.find(([n]) => n === 'Set-Cookie')?.[1], 'r=1');

  requests.length = 0;
  const sameOriginFollowed = await transport.send({
    method: 'POST',
    url: 'https://one.example/same',
    headers: 'Authorization: Bearer secret\nX-Keep: yes',
    body: 'payload',
    timeout_ms: 0,
    follow_redirects: true,
  });
  assert.equal(sameOriginFollowed.url, 'https://two.example/end');
  assert.equal(requests.length, 3);
  assert.equal(requests[1].method, 'POST');
  assert.equal(requests[1].body, 'payload');
  assert.equal(requests[1].wireHeaders.some(h => h.name.toLowerCase() === 'authorization'), true);
  assert.equal(requests[2].wireHeaders.some(h => h.name.toLowerCase() === 'authorization'), false);
  assert.equal(requests[2].wireHeaders.find(h => h.name === 'X-Keep')?.value, 'yes');

  requests.length = 0;
  const followed = await transport.send({
    method: 'POST',
    url: 'http://one.example/start',
    headers: 'Authorization: Bearer secret\nCookie: sid=1\nX-Keep: yes',
    body: 'payload',
    timeout_ms: 0,
    follow_redirects: true,
  });

  assert.equal(followed.url, 'https://two.example/end');
  assert.equal(followed.https_upgrade_url, 'https://one.example/mid');
  assert.equal(requests.length, 3);
  assert.equal(requests[1].method, 'GET');
  assert.equal(requests[1].body, undefined);
  // HTTP -> HTTPS changes origin, so credentials and cookies are stripped cleanly.
  assert.equal(requests[1].wireHeaders.some(h => h.name.toLowerCase() === 'authorization'), false);
  assert.equal(requests[1].wireHeaders.some(h => h.name.toLowerCase() === 'cookie'), false);
  assert.equal(requests[2].wireHeaders.find(h => h.name === 'X-Keep')?.value, 'yes');
  assert.deepEqual(
    followed.timeline.filter(e => e.label.endsWith('response received')).map(e => e.label),
    ['302 response received', '307 response received', '200 response received'],
  );
  transport.dispose();
});

test('enforces redirect limit, rejects non-empty GET body, enriches network errors, and aborts on timeout', async () => {
  const fake = createFakeExtension({
    blocking: false,
    onFetchHeaders: ({ url }) => {
      if (url.endsWith('/err')) return { networkError: 'net::ERR_CONNECTION_REFUSED' };
      return {
        opaqueRedirect: true,
        statusCode: 302,
        responseHeaders: [{ name: 'Location', value: 'https://loop.example/next' }],
      };
    },
  });
  const transport = createExtensionTransport({
    fetchImpl: fake.fetchImpl,
    extension: fake.extension,
    locationOrigin: 'chrome-extension://ext-id-1234',
    now: fake.now,
  });

  await assert.rejects(
    () => transport.send({ method: 'GET', url: 'https://api.example/', headers: '', body: 'data', follow_redirects: true, timeout_ms: 0 }),
    /GET requests cannot carry a body/,
  );

  await assert.rejects(
    () => transport.send({ method: 'GET', url: 'https://loop.example/next', headers: '', follow_redirects: true, timeout_ms: 0 }),
    /Too many redirects/,
  );

  await assert.rejects(
    () => transport.send({ method: 'GET', url: 'https://down.example/err', headers: '', follow_redirects: true, timeout_ms: 0 }),
    err => /net::ERR_CONNECTION_REFUSED/.test(err.message) && Array.isArray(err.timeline),
  );

  const slowTransport = createExtensionTransport({
    fetchImpl: (_url, init) => new Promise((_, reject) => {
      init.signal.addEventListener('abort', () => reject(new DOMException('Aborted', 'AbortError')));
    }),
    extension: fake.extension,
    locationOrigin: 'chrome-extension://ext-id-1234',
    now: fake.now,
  });
  await assert.rejects(
    () => slowTransport.send({ method: 'GET', url: 'https://slow.example/', headers: '', follow_redirects: true, timeout_ms: 10 }),
    err => err.message === 'The upstream request timed out' && Array.isArray(err.timeline),
  );

  slowTransport.dispose();
  transport.dispose();
});

test('responses without a Content-Type are sniffed from their bytes', async () => {
  const bodies = [new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), 'plain words'];
  const fake = createFakeExtension({
    onFetchHeaders: () => ({ statusCode: 200, statusLine: 'HTTP/1.1 200 OK', responseHeaders: [], body: bodies.shift() }),
  });
  const transport = createExtensionTransport({
    fetchImpl: fake.fetchImpl,
    extension: fake.extension,
    locationOrigin: 'chrome-extension://ext-id-1234',
    now: fake.now,
  });
  const request = { method: 'GET', url: 'https://api.example/', headers: '', timeout_ms: 0, follow_redirects: true };
  const binary = await transport.send(request);
  assert.equal(binary.format, 'binary');
  assert.equal(binary.body.type, 'application/octet-stream');
  assert.equal(binary.body.size, 8);
  const text = await transport.send(request);
  assert.equal(text.format, 'text');
  assert.equal(text.body, 'plain words');
  transport.dispose();
});
