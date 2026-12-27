import {
  observeColorScheme, readColorScheme, selectTheme, storeCustomThemes, toggleColorSchemeOverride,
} from './color-scheme.js';
import { createThemeSearch } from './theme-registry.js';

const MAX_THEME_SIZE = 32 * 1024 * 1024;

// Handles the requests of the Theme dialog, and reports theme changes to it, with
// the functions of theme_host.rs. Returns a function which stops both.
export function installThemeControls(wasm) {
  const listeners = new AbortController();
  const listen = (name, listener) =>
    window.addEventListener(`gpui-json5-${name}`, ({ detail }) => listener(detail), { signal: listeners.signal });

  const input = document.createElement('input');
  input.type = 'file';
  input.accept = '.json,.jsonc,.json5,.vsix,.icls,.xml,.jar,.zip,.tmTheme,.yaml,.yml';
  input.multiple = true;
  input.hidden = true;
  document.body.append(input);
  input.addEventListener('change', async () => {
    const files = [...input.files];
    input.value = '';
    for (const [index, file] of files.entries()) {
      // Anything larger is not a theme, and gets the error of an empty file.
      const contents = file.size > MAX_THEME_SIZE ? new ArrayBuffer(0)
        : await file.arrayBuffer().catch(() => new ArrayBuffer(0));
      wasm.import_theme(file.name, new Uint8Array(contents), index === 0);
    }
  });

  const search = createThemeSearch({
    onFiles: (query, extension, files) =>
      wasm.add_found_themes(query, extension, [...files.keys()], [...files.values()]),
    onArchive: (query, extension, archive) => wasm.add_found_archive(query, extension, archive),
    onDone: (query, next, failed) => wasm.finish_theme_search(query, next, failed),
  });

  listen('toggle-color-scheme', toggleColorSchemeOverride);
  listen('select-theme', selectTheme);
  listen('store-custom-themes', storeCustomThemes);
  listen('import-theme', () => input.click());
  listen('search-themes', ({ query, offset }) => { void search(query, offset); });
  const stopObserving = observeColorScheme(
    () => applyColorScheme(wasm),
    json => wasm.set_custom_themes(json),
  );
  return () => {
    listeners.abort();
    stopObserving();
    input.remove();
  };
}

export function applyColorScheme(wasm) {
  const { dark, overridden, darkTheme, lightTheme } = readColorScheme();
  wasm.set_color_scheme(dark, overridden, darkTheme, lightTheme);
}
