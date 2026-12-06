import { test } from 'node:test';
import assert from 'node:assert/strict';
import { Worker } from 'node:worker_threads';

async function withWorker(run) {
  const worker = new Worker(new URL('./document-worker.node.js', import.meta.url));
  const response = (request) => new Promise((resolve, reject) => {
    const onMessage = data => {
      if (data.type === 'progress') return;
      worker.off('message', onMessage);
      worker.off('error', onError);
      if (data.type === 'error') reject(new Error(data.message));
      else resolve(data);
    };
    const onError = error => { worker.off('message', onMessage); reject(error); };
    worker.on('message', onMessage);
    worker.once('error', onError);
    worker.postMessage(request);
  });
  try {
    return await run(response);
  } finally {
    await worker.terminate();
  }
}

test('large-file processing runs in the worker while the caller remains responsive', { timeout: 20000 }, async () => {
  await withWorker(async (response) => {
    const source = JSON.stringify({ entries: Array.from({ length: 20000 }, (_, index) => ({
      id: index, name: `entry-${index}`, enabled: true, value: [index, index + 1, index + 2],
    })) });
    let ticks = 0;
    const timer = setInterval(() => { ticks += 1; }, 1);
    try {
      const opened = await response({ type: 'open', id: 1, name: 'large.json', file: new File([source], 'large.json') });
      assert.equal(opened.type, 'opened');
      assert.ok(opened.highlights instanceof Uint32Array);
      assert.ok(opened.highlights.length > 100000);
      assert.ok(opened.folds.length > 40000);
      assert.ok(ticks > 5);
      const saved = await response({ type: 'save', id: 1, revision: 0, name: 'large.json', formatting: 'keep' });
      assert.equal(saved.content, source);
    } finally {
      clearInterval(timer);
    }
  });
});

test('empty and blank documents open cleanly and save/convert as empty in the worker', async () => {
  await withWorker(async (response) => {
    for (const [index, contents] of ['', '   '].entries()) {
      const id = index + 1;
      const opened = await response({ type: 'open', id, name: 'empty.json5', contents });
      assert.equal(opened.type, 'opened');
      assert.equal(opened.diagnostics, '[]');

      for (const formatting of ['keep', 'minimize', 'indent']) {
        const saved = await response({ type: 'save', id, revision: 0, name: 'empty.json5', formatting, convert_to_json: true });
        assert.equal(saved.type, 'saved');
        assert.equal(saved.content, '');
      }

      const converted = await response({ type: 'convert', id, revision: 0 });
      assert.equal(converted.type, 'converted');
      assert.equal(converted.content, '');
    }
  });
});

test('minimize-json compacts valid JSON and auto-converted JSON5 while keeping raw JSON5 intact', async () => {
  const indentedJson = '{\n  "z": 2,\n  "a": [\n    1,\n    true\n  ]\n}';
  const json5 = "{\n  // note\n  z: 2,\n  a: ['hi',],\n}";
  await withWorker(async (response) => {
    await response({ type: 'open', id: 1, name: 'strict.json', contents: indentedJson });
    await response({ type: 'open', id: 2, name: 'draft.json5', contents: json5 });

    const convertedMinJson = await response({
      type: 'save', id: 1, revision: 0, name: 'strict.json', formatting: 'minimize', convert_to_json: true,
    });
    assert.equal(convertedMinJson.content, '{"z":2,"a":[1,true]}');

    const convertedMinJson5 = await response({
      type: 'save', id: 2, revision: 0, name: 'draft.json5', formatting: 'minimize', convert_to_json: true,
    });
    assert.equal(convertedMinJson5.content, '{"z":2,"a":["hi"]}');

    const convertedKeepJson = await response({
      type: 'save', id: 1, revision: 0, name: 'strict.json', formatting: 'keep', convert_to_json: true,
    });
    assert.equal(convertedKeepJson.content, indentedJson);

    const convertedKeepJson5 = await response({
      type: 'save', id: 2, revision: 0, name: 'draft.json5', formatting: 'keep', convert_to_json: true,
    });
    assert.equal(convertedKeepJson5.content, '{\n  "z": 2,\n  "a": [\n    "hi"\n  ]\n}');

    const rawMinJson = await response({
      type: 'save', id: 1, revision: 0, name: 'strict.json', formatting: 'minimize-json', convert_to_json: false,
    });
    assert.equal(rawMinJson.content, '{"z":2,"a":[1,true]}');

    const rawMinJson5 = await response({
      type: 'save', id: 2, revision: 0, name: 'draft.json5', formatting: 'minimize-json', convert_to_json: false,
    });
    assert.equal(rawMinJson5.content, json5);

    const rawKeepJson = await response({
      type: 'save', id: 1, revision: 0, name: 'strict.json', formatting: 'keep', convert_to_json: false,
    });
    assert.equal(rawKeepJson.content, indentedJson);

    const rawKeepJson5 = await response({
      type: 'save', id: 2, revision: 0, name: 'draft.json5', formatting: 'keep', convert_to_json: false,
    });
    assert.equal(rawKeepJson5.content, json5);
  });
});
