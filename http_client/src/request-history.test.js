import assert from 'node:assert/strict';
import test from 'node:test';
import { historyRequestPreview, isClosedTab, pruneClosedTabs, storeWorkspace } from './request-history.js';

const day = 24 * 60 * 60 * 1000;
const active = { id: 4, request: { url: 'https://example.com/active' } };
const newest = { id: 3, closed_at: 10 * day };
const expired = { id: 1, closed_at: 8 * day };

test('the history preview uses the selected body format and the saved header rows', () => {
  const tab = {
    json_body: '{"draft":true}',
    request: {
      headers: {
        rows: [
          { name: 'Accept', value: '*/*' },
          { name: 'X-Disabled', value: 'skip', enabled: false },
          { name: '', value: 'ignored' },
        ],
      },
      body_format: 'multi_part',
      multipart: 'field=value',
    },
  };
  assert.deepEqual(historyRequestPreview(tab), {
    headers: 'Accept: */*',
    body_format: 'multi_part',
    body: 'field=value',
  });
});

test('entry limits keep the newest closed tabs; day limits expire by close time', () => {
  const recent = { id: 2, closed_at: 9.5 * day };
  const closed = [expired, newest, recent];
  const limits = { days: 2, entries: 1 };
  assert.deepEqual(pruneClosedTabs(closed, { ...limits, mode: 'entries' }, 10 * day), [newest]);
  assert.deepEqual(pruneClosedTabs(closed, { ...limits, mode: 'days' }, 10 * day), [newest, recent]);
  assert.deepEqual(pruneClosedTabs(closed, { ...limits, mode: 'days', days: 0 }, 10 * day), []);
});

test('a tab is stored once and closing it moves the same id into history', () => {
  let stored;
  const storage = { setItem: (_key, value) => { stored = JSON.parse(value); } };
  const policy = { mode: 'entries', entries: 20 };
  const workspace = { active_tab: 4, next_tab_id: 5, tabs: [active] };
  const oldSnapshot = { ...active, closed_at: 1 };
  storeWorkspace(storage, 'workspace', workspace, [newest, oldSnapshot], policy);
  assert.deepEqual(stored.tabs, [active, newest]);
  assert.deepEqual(stored.tabs.filter(isClosedTab), [newest]);

  const closed = { ...active, closed_at: newest.closed_at + 1 };
  const next = { id: 5 };
  storeWorkspace(storage, 'workspace', { active_tab: 5, next_tab_id: 6, tabs: [next] },
    [newest, closed], { mode: 'entries', entries: 1 });
  assert.deepEqual(stored.tabs, [next, closed]);
  assert.equal(stored.next_tab_id, 6);
});

test('storage pressure sheds closed history before active tabs or attachments', () => {
  let stored;
  const attachment = { name: 'request.bin' };
  const withAttachment = { ...active, attachment };
  const storage = { setItem: (_key, value) => {
    const workspace = JSON.parse(value);
    if (workspace.tabs.length > 2) {
      const error = new Error('Full');
      error.name = 'QuotaExceededError';
      throw error;
    }
    stored = workspace;
  } };
  const result = storeWorkspace(storage, 'workspace', { tabs: [withAttachment] },
    [newest, expired], { mode: 'entries', entries: 20 });
  assert.deepEqual(stored.tabs, [withAttachment, newest]);
  assert.equal(result.droppedForSpace, 1);
  assert.equal(result.omittedAttachments, false);
});
