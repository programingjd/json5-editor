// Restore the explicit choices before first paint. CSS chooses the system default.
try {
  const root = document.documentElement;
  const value = localStorage.getItem('gpui-json5-editor.theme-override');
  if (value === 'light' || value === 'dark') {
    root.setAttribute('data-color-scheme-override', value);
  }
  for (const mode of ['light', 'dark']) {
    const theme = localStorage.getItem(`gpui-json5-editor.${mode}-theme`);
    const [id, background, foreground] = theme?.split(' ') ?? [];
    if (!foreground) continue;
    root.setAttribute(`data-${mode}-theme`, id);
    root.style.setProperty(`--${mode}-background`, background);
    root.style.setProperty(`--${mode}-foreground`, foreground);
  }
} catch { /* CSS still supplies the system scheme when storage is unavailable. */ }
