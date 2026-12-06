import { fileURLToPath } from 'node:url';
import { createEditorConfig } from '../../editor/vite.config.mjs';

export default async function httpClientExtensionConfig() {
  const config = await createEditorConfig(new URL('.', import.meta.url), {
    outDir: fileURLToPath(new URL('../../target/http-client-extension-web', import.meta.url)),
    wasmModule: 'gpui_http_client_web',
  });
  config.plugins.push({
    name: 'http-client-extension-html',
    transformIndexHtml: {
      order: 'post',
      handler: html => html
        .replace('<title>JSON5 Editor</title>', '<title>HTTP Client</title>')
        .replace('</head>', '    <link rel="icon" type="image/png" href="/icons/icon-32.png" />\n  </head>'),
    },
  });
  return config;
}
