const extension = globalThis.browser ?? globalThis.chrome;
const clientPage = extension.runtime.getURL('index.html');

async function clearSessionRules(predicate = null) {
  const dnr = extension.declarativeNetRequest;
  if (!dnr?.getSessionRules || !dnr?.updateSessionRules) return;
  try {
    const rules = await dnr.getSessionRules();
    const removeRuleIds = (predicate ? rules.filter(predicate) : rules).map(rule => rule.id);
    if (removeRuleIds.length > 0) {
      await dnr.updateSessionRules({ removeRuleIds });
    }
  } catch (error) {
    console.warn('Could not clean up session request rules:', error);
  }
}

extension.action.onClicked.addListener(() => {
  void extension.tabs.create({ url: clientPage });
});

extension.tabs?.onRemoved?.addListener(tabId => {
  void clearSessionRules(rule => rule.condition?.tabIds?.includes(tabId));
});

extension.runtime?.onInstalled?.addListener(() => {
  void clearSessionRules();
});

extension.runtime?.onStartup?.addListener(() => {
  void clearSessionRules();
});
