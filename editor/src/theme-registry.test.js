import { afterEach, mock, test } from 'node:test';
import assert from 'node:assert/strict';
import { createThemeSearch } from './theme-registry.js';

const FILES = 'https://open-vsx.org/vscode/unpkg/';
const { fetch } = globalThis;
afterEach(() => {
  globalThis.fetch = fetch;
  mock.restoreAll();
  mock.timers.reset();
});

function setup(responses) {
  mock.method(console, 'warn', () => {});
  mock.timers.enable({ apis: ['setTimeout'] });
  const requests = [];
  globalThis.fetch = async (url, { signal }) => {
    requests.push(url);
    signal.throwIfAborted();
    const body = responses(new URL(url));
    if (body === undefined) return new Response('', { status: 404 });
    return new Response(body instanceof Uint8Array ? body : typeof body === 'string' ? body : JSON.stringify(body));
  };
  const events = [];
  const search = createThemeSearch({
    onFiles: (query, id, files) => events.push([query, id, Object.fromEntries(files)]),
    onArchive: (query, id, bytes) => events.push([query, id, bytes]),
    onDone: (...result) => events.push(['done', ...result]),
  });
  return { requests, events, search };
}

const extension = (namespace, name) => ({
  namespace, name, version: '1.0.0', files: { download: `https://open-vsx.org/${name}.vsix` },
});

test('finds the theme files of extensions in the order of the results', async () => {
  const manifest = JSON.stringify({ contributes: { themes: [
    { path: './themes/a b.json' }, { path: 'themes/missing.json' }, { path: './themes/base.json' },
  ] } });
  const child = '{ "include": "../base/sky.json" }';
  const { requests, events, search } = setup(({ pathname, searchParams }) => ({
    '/api/-/search': () => ({
      totalSize: 41,
      extensions: [extension('one', 'sky'), extension('two', 'icons'), extension('vscode', 'red'), extension('gone', 'x')],
      query: assert.deepEqual(Object.fromEntries(searchParams),
        { query: 'sky & sea', category: 'Themes', offset: '0', size: '20' }),
    }),
    '/vscode/unpkg/one/sky/1.0.0/extension/package.json': () => manifest,
    '/vscode/unpkg/one/sky/1.0.0/extension/themes/a%20b.json': () => child,
    '/vscode/unpkg/one/sky/1.0.0/extension/themes/base.json': () => '{}',
    '/vscode/unpkg/one/sky/1.0.0/extension/base/sky.json': () => '{ "colors": {} }',
    '/vscode/unpkg/two/icons/1.0.0/extension/package.json': () => ({ contributes: { iconThemes: [] } }),
    '/red.vsix': () => new Uint8Array([80, 75]),
  })[pathname]?.());
  const done = search('sky & sea', 0);
  assert.equal(requests.length, 0, 'waits for a pause in typing');
  mock.timers.tick(300);
  await done;
  assert.deepEqual(events, [
    ['sky & sea', 'one.sky', {
      'extension/package.json': manifest,
      'extension/themes/a b.json': child,
      'extension/themes/missing.json': '',
      'extension/themes/base.json': '{}',
      'extension/base/sky.json': '{ "colors": {} }',
    }],
    ['sky & sea', 'vscode.red', new Uint8Array([80, 75])],
    ['done', 'sky & sea', 20, false],
  ]);
  assert.ok(requests.includes(`${FILES}gone/x/1.0.0/extension/package.json`));
});

test('only loads the matching themes of a large collection', async () => {
  const themes = Array.from({ length: 300 }, (_, index) => ({ label: `Sky ${index % 3 ? 'Dark' : 'Light'}`, path: `${index}.json` }));
  const { events, search } = setup(({ pathname }) => {
    if (pathname === '/api/-/search') return { totalSize: 21, extensions: [extension('one', 'all')] };
    return pathname.endsWith('/package.json') ? { contributes: { themes } } : '{}';
  });
  for (const query of ['light sky', 'sky', 'sea']) await search(query, 20);
  // With the manifest
  assert.deepEqual(events.filter(([kind]) => kind !== 'done').map(([query, , files]) => [query, Object.keys(files).length]),
    [['light sky', 101], ['sky', 101]]);
  assert.ok(events[0][2]['extension/297.json'] && !events[0][2]['extension/1.json']);
});

test('only reports the latest search', async () => {
  const { requests, events, search } = setup(() => ({ totalSize: 0, extensions: [] }));
  const searches = [search('no', 0), search('nor', 0), search('nord', 0)];
  mock.timers.tick(300);
  await Promise.all(searches);
  assert.equal(requests.length, 1);
  assert.deepEqual(events, [['done', 'nord', 0, false]]);

  const stopped = search('nord', 0);
  await search('', 0);
  mock.timers.tick(300);
  await stopped;
  assert.equal(events.length, 1);
});

test('stops after a page without color themes, and reports failures', async () => {
  const { events, search } = setup(({ pathname, searchParams }) => {
    if (searchParams.get('query') === 'offline') return undefined;
    if (pathname === '/api/-/search') return { totalSize: 90, extensions: [extension('two', 'icons')] };
    return { contributes: {} };
  });
  // Further pages do not wait for typing.
  await search('icons', 20);
  await search('offline', 20);
  assert.deepEqual(events, [['done', 'icons', 0, false], ['done', 'offline', 0, true]]);
});
