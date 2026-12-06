import { reportHttpClientError, startHttpClient } from './app.js';
import { createPreviewTransport } from './transport.js';
import { preview } from './preview.js';
import { createProxyTransport } from '../proxy/client.js';

const demo = new URLSearchParams(location.search).has('preview');
const initial = demo ? preview : null;
const transport = demo ? createPreviewTransport(preview.response) : createProxyTransport();
void startHttpClient({
  transport,
  initial,
  rememberTabs: !demo,
  isolateOpenTabs: true,
}).catch(reportHttpClientError);
