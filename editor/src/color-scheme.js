const ATTRIBUTE = 'data-color-scheme-override';
const STORAGE_KEY = 'gpui-json5-editor.theme-override';
const CUSTOM_THEMES_KEY = 'gpui-json5-editor.custom-themes';
const THEME_ATTRIBUTES = { light: 'data-light-theme', dark: 'data-dark-theme' };
const themeKey = mode => `gpui-json5-editor.${mode}-theme`;
const isScheme = value => value === 'light' || value === 'dark';

function cssSchemes() {
  const style = getComputedStyle(document.documentElement);
  const scheme = style.getPropertyValue('--color-scheme').trim();
  const system = style.getPropertyValue('--system-color-scheme').trim();
  if (!isScheme(scheme) || !isScheme(system)) throw new Error('The editor color-scheme stylesheet is missing');
  return { scheme, system };
}

export function readColorScheme() {
  const { scheme, system } = cssSchemes();
  const root = document.documentElement;
  const override = root.getAttribute(ATTRIBUTE);
  return {
    dark: scheme === 'dark',
    overridden: isScheme(override) && override !== system,
    // An empty id is the default theme.
    darkTheme: root.getAttribute(THEME_ATTRIBUTES.dark) ?? '',
    lightTheme: root.getAttribute(THEME_ATTRIBUTES.light) ?? '',
  };
}

function store(key, value) {
  try {
    if (value) localStorage.setItem(key, value);
    else localStorage.removeItem(key);
  } catch { /* The HTML attributes retain this session's choice without storage. */ }
}

// The editor owns the contents of this value.
export function readCustomThemes() {
  try { return localStorage.getItem(CUSTOM_THEMES_KEY) ?? ''; }
  catch { return ''; }
}

export function storeCustomThemes(json) {
  store(CUSTOM_THEMES_KEY, json);
}

function setOverride(value, persist = true) {
  const root = document.documentElement;
  if (isScheme(value)) root.setAttribute(ATTRIBUTE, value);
  else root.removeAttribute(ATTRIBUTE);
  if (persist) store(STORAGE_KEY, isScheme(value) ? value : '');
}

// The stored value includes the page colors, which are needed before the
// editor has loaded: "<id> <background> <foreground>", as in initial-theme.js.
function setTheme(mode, value) {
  const root = document.documentElement;
  const [id, background, foreground] = value?.split(' ') ?? [];
  if (foreground) {
    root.setAttribute(THEME_ATTRIBUTES[mode], id);
    root.style.setProperty(`--${mode}-background`, background);
    root.style.setProperty(`--${mode}-foreground`, foreground);
  } else {
    root.removeAttribute(THEME_ATTRIBUTES[mode]);
    root.style.removeProperty(`--${mode}-background`);
    root.style.removeProperty(`--${mode}-foreground`);
  }
}

// Remembers one theme for each mode.
export function selectTheme({ dark, id, background, foreground }) {
  const mode = dark ? 'dark' : 'light';
  const value = id ? `${id} ${background} ${foreground}` : '';
  setTheme(mode, value);
  store(themeKey(mode), value);
}

export function toggleColorSchemeOverride() {
  const { scheme, system } = cssSchemes();
  const next = scheme === 'dark' ? 'light' : 'dark';
  setOverride(next === system ? '' : next);
}

export function observeColorScheme(onChange, onCustomThemes) {
  const root = document.documentElement;
  const signal = document.createElement('span');
  signal.id = 'color-scheme-observer';
  signal.setAttribute('aria-hidden', 'true');
  document.body.append(signal);
  let previous = '';
  const synchronize = () => {
    const override = root.getAttribute(ATTRIBUTE);
    // Returning to the system scheme clears both the attribute and saved choice.
    if (override !== null && (!isScheme(override) || override === cssSchemes().system)) setOverride('');
    const state = readColorScheme();
    const key = Object.values(state).join(':');
    if (key !== previous) {
      previous = key;
      onChange(state);
    }
  };
  const resize = new ResizeObserver(synchronize);
  resize.observe(signal);
  const attributes = new MutationObserver(synchronize);
  attributes.observe(root, { attributes: true, attributeFilter: [ATTRIBUTE, ...Object.values(THEME_ATTRIBUTES)] });
  const storage = event => {
    if (event.key === STORAGE_KEY || event.key === null) setOverride(event.newValue, false);
    if (event.key === CUSTOM_THEMES_KEY || event.key === null) onCustomThemes(event.newValue ?? '');
    for (const mode of ['light', 'dark']) {
      if (event.key === themeKey(mode) || event.key === null) setTheme(mode, event.newValue);
    }
  };
  window.addEventListener('storage', storage);
  window.addEventListener('pageshow', synchronize);
  queueMicrotask(synchronize);
  return () => {
    resize.disconnect();
    attributes.disconnect();
    window.removeEventListener('storage', storage);
    window.removeEventListener('pageshow', synchronize);
    signal.remove();
  };
}
