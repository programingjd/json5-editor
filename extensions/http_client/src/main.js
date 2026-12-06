import { startHttpClient, reportHttpClientError } from '../../../http_client/src/app.js';
import { createExtensionTransport } from './transport.js';

const transport = createExtensionTransport();
void startHttpClient({
  transport,
  rememberTabs: true,
  isolateOpenTabs: true,
}).catch(reportHttpClientError);
