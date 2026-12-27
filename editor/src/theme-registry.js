// Finds color themes of VS Code extensions in the Open VSX Registry, which
// needs no key. The previews are drawn from the theme files themselves.
const REGISTRY = 'https://open-vsx.org';
const PAGE_SIZE = 20;
const MAX_THEMES = 100;
const TYPING_PAUSE = 300;
const TIMEOUT = 15_000;

async function request(url, signal) {
  const response = await fetch(url, {
    referrerPolicy: 'no-referrer',
    signal: AbortSignal.any([signal, AbortSignal.timeout(TIMEOUT)]),
  });
  if (!response.ok) throw new Error(`${response.status} ${url}`);
  return response;
}

// Resolves a path written in another file, like `join` in theme_import.rs.
function join(file, path) {
  const parts = file.split('/').slice(0, -1);
  for (const part of path.split('/')) {
    if (part === '..') parts.pop();
    else if (part && part !== '.') parts.push(part);
  }
  return parts.join('/');
}

// Loads the manifest of an extension and its color themes only: the rest,
// such as screenshots, can be large.
async function loadFiles(query, { namespace, name, version }, signal) {
  const root = [REGISTRY, 'vscode/unpkg', namespace, name, version].join('/');
  const files = new Map();
  const load = async path => {
    files.set(path, '');
    const url = `${root}/${path.split('/').map(encodeURIComponent).join('/')}`;
    files.set(path, await (await request(url, signal)).text());
    return files.get(path);
  };
  const loadTheme = async path => {
    if (files.has(path)) return;
    // A theme can extend another file.
    const others = (await load(path)).matchAll(/"(?:include|tokenColors)"\s*:\s*"([^"]+)"/g);
    await Promise.all([...others].map(([, other]) => loadTheme(join(path, other))));
  };
  const manifest = 'extension/package.json';
  let themes = JSON.parse(await load(manifest)).contributes?.themes ?? [];
  // Whole collections have hundreds of themes.
  if (themes.length > MAX_THEMES) {
    const words = query.toLowerCase().split(/\s+/);
    themes = themes.filter(({ label }) => words.every(word => label?.toLowerCase().includes(word)))
      .slice(0, MAX_THEMES);
  }
  // Without one of its themes, the others can still be shown.
  await Promise.all(themes.map(theme => loadTheme(join(manifest, theme.path)).catch(() => {})));
  return themes.length ? files : null;
}

async function loadExtension(query, extension, signal) {
  // The registry only has the themes which come with VS Code as (small) archives.
  if (extension.namespace !== 'vscode') return loadFiles(query, extension, signal);
  return new Uint8Array(await (await request(extension.files.download, signal)).arrayBuffer());
}

// Returns a function which searches from an offset, in place of its previous
// search. It reports the extensions which have themes in order, with their
// files or archive, and then the offset of the next ones or 0.
export function createThemeSearch({ onFiles, onArchive, onDone }) {
  let current = new AbortController();
  return async (query, offset) => {
    current.abort();
    current = new AbortController();
    const { signal } = current;
    if (!query) return;
    let next = 0;
    let failed = false;
    try {
      if (!offset) await new Promise(resolve => { setTimeout(resolve, TYPING_PAUSE); });
      if (signal.aborted) return;
      const parameters = new URLSearchParams({ query, category: 'Themes', offset, size: PAGE_SIZE });
      const { extensions, totalSize } = await (await request(`${REGISTRY}/api/-/search?${parameters}`, signal)).json();
      const pending = extensions.map(extension => loadExtension(query, extension, signal).catch(error => {
        if (!signal.aborted) console.warn('Theme search:', error);
        return null;
      }));
      for (const [index, { namespace, name }] of extensions.entries()) {
        const themes = await pending[index];
        if (signal.aborted) return;
        if (!themes) continue;
        // Extensions without color themes, such as icons, do not get a next page.
        if (offset + PAGE_SIZE < totalSize) next = offset + PAGE_SIZE;
        if (themes instanceof Map) onFiles(query, `${namespace}.${name}`, themes);
        else onArchive(query, `${namespace}.${name}`, themes);
      }
    } catch (error) {
      if (signal.aborted) return;
      console.warn('Theme search:', error);
      failed = true;
    }
    onDone(query, next, failed);
  };
}
