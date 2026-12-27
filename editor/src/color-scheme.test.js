import { afterEach, beforeEach, test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import {
  readColorScheme, readCustomThemes, selectTheme, storeCustomThemes, toggleColorSchemeOverride,
} from './color-scheme.js';

const NORD = { dark: true, id: 'nord', background: '#2E3440', foreground: '#E5E9F0' };
const GITHUB = { dark: false, id: 'github', background: '#FFFFFF', foreground: '#454C54' };

function makePage(stored = {}, system = 'dark') {
  const attributes = new Map();
  const properties = new Map();
  const entries = new Map(Object.entries(stored));
  const documentElement = {
    getAttribute: name => attributes.get(name) ?? null,
    setAttribute: (name, value) => attributes.set(name, value),
    removeAttribute: name => attributes.delete(name),
    style: {
      setProperty: (name, value) => properties.set(name, value),
      removeProperty: name => properties.delete(name),
    },
  };
  return {
    attributes,
    properties,
    entries,
    globals: {
      document: { documentElement },
      localStorage: {
        getItem: key => entries.get(key) ?? null,
        setItem: (key, value) => entries.set(key, value),
        removeItem: key => entries.delete(key),
      },
      // The style sheet of index.html.
      getComputedStyle: () => ({
        getPropertyValue: name => name === '--system-color-scheme'
          ? system : attributes.get('data-color-scheme-override') ?? system,
      }),
    },
  };
}

const previous = {};
let page;
function use(nextPage) {
  page = nextPage;
  for (const [name, value] of Object.entries(page.globals)) {
    Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
  }
}

beforeEach(() => {
  for (const name of ['document', 'localStorage', 'getComputedStyle']) {
    previous[name] = Object.getOwnPropertyDescriptor(globalThis, name);
  }
  use(makePage());
});

afterEach(() => {
  for (const [name, descriptor] of Object.entries(previous)) {
    if (descriptor) Object.defineProperty(globalThis, name, descriptor);
    else delete globalThis[name];
  }
});

test('the default themes follow the system', () => {
  assert.deepEqual(readColorScheme(), { dark: true, overridden: false, darkTheme: '', lightTheme: '' });
  assert.equal(page.entries.size, 0);
});

test('each mode remembers its theme', () => {
  selectTheme(NORD);
  assert.deepEqual(readColorScheme(), { dark: true, overridden: false, darkTheme: 'nord', lightTheme: '' });
  selectTheme(GITHUB);
  assert.deepEqual(readColorScheme(), { dark: true, overridden: false, darkTheme: 'nord', lightTheme: 'github' });
  toggleColorSchemeOverride();
  assert.deepEqual(readColorScheme(), { dark: false, overridden: true, darkTheme: 'nord', lightTheme: 'github' });
});

test('the default theme clears the saved one', () => {
  selectTheme(NORD);
  selectTheme({ dark: true, id: '', background: '#2B2B2B', foreground: '#A9B7C6' });
  assert.equal(readColorScheme().darkTheme, '');
  assert.equal(page.properties.size, 0);
  assert.equal(page.entries.size, 0);
});

test('the start-up script restores what was chosen', () => {
  selectTheme(NORD);
  selectTheme(GITHUB);
  toggleColorSchemeOverride();
  const chosen = page;
  use(makePage(Object.fromEntries(chosen.entries)));
  const script = readFileSync(new URL('./initial-theme.js', import.meta.url), 'utf8');
  runInNewContext(script, page.globals);
  assert.deepEqual(page.attributes, chosen.attributes);
  assert.deepEqual(page.properties, chosen.properties);
  assert.deepEqual(readColorScheme(), { dark: false, overridden: true, darkTheme: 'nord', lightTheme: 'github' });
});

test('a choice lasts for the session without storage', () => {
  page.globals.localStorage.setItem = () => { throw new Error('denied'); };
  selectTheme(NORD);
  assert.equal(readColorScheme().darkTheme, 'nord');
  storeCustomThemes('[]');
  assert.equal(readCustomThemes(), '');
});

test('custom themes are saved', () => {
  assert.equal(readCustomThemes(), '');
  storeCustomThemes('[1]');
  assert.equal(readCustomThemes(), '[1]');
  storeCustomThemes('');
  assert.equal(page.entries.size, 0);
});
