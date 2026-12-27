export function buildTargets(chromium) {
  const firefox = structuredClone(chromium);
  delete firefox.minimum_chrome_version;
  delete firefox.key;
  firefox.permissions = ['webRequest', 'webRequestBlocking', 'unlimitedStorage'];
  firefox.background = { scripts: ['src/background.js'], type: 'module' };
  firefox.browser_specific_settings = {
    gecko: {
      id: 'http-client@programingjd.github.io',
      strict_min_version: '140.0',
      data_collection_permissions: { required: ['none'] },
    },
  };
  return [
    { directory: 'dist', label: 'Chromium MV3', manifest: chromium },
    { directory: 'dist-firefox', label: 'Firefox MV3', manifest: firefox },
  ];
}
