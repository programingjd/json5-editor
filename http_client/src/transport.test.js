import assert from 'node:assert/strict';
import test from 'node:test';
import {
  extractBinaryFile, isHtmlResponse, prepareRequestBody, sniffResponseFormat,
} from './transport.js';

test('form bodies preserve repeated fields and equals signs in values', () => {
  const fields = 'tag=one\r\ntag=two=three\n\n';
  assert.equal(prepareRequestBody('url_encoded', fields).toString(), 'tag=one&tag=two%3Dthree');
  assert.deepEqual(prepareRequestBody('multi_part', fields).getAll('tag'), ['one', 'two=three']);
  assert.throws(() => prepareRequestBody('url_encoded', 'missing equals'), /name=value/);
});

test('text, binary, and absent bodies keep their transport types', () => {
  const binary = new File([new Uint8Array([0, 255])], 'data.bin');
  assert.equal(prepareRequestBody('text', '  plain text\n'), '  plain text\n');
  assert.equal(prepareRequestBody('binary', '', binary), binary);
  const emptyBinary = prepareRequestBody('binary', '');
  assert.ok(emptyBinary instanceof Blob);
  assert.equal(emptyBinary.size, 0);
  assert.equal(prepareRequestBody('no_body', 'retained draft', binary), undefined);
});

test('extractBinaryFile accepts dropped files, unnamed blobs, and plain text', async () => {
  const file = new File([new Uint8Array([1, 2, 3])], 'payload.bin', { type: 'application/octet-stream' });
  assert.equal(extractBinaryFile({ files: [file] }, 'dropped'), file);

  const unnamed = new File([new Uint8Array([9, 8])], '', { type: 'image/png' });
  const pastedImage = extractBinaryFile({ items: [{ kind: 'file', getAsFile: () => unnamed }] }, 'pasted');
  assert.equal(pastedImage.name, 'pasted image');
  assert.equal(pastedImage.size, 2);

  const syntheticImage = new File([new Uint8Array([7, 6])], 'image.png', { type: 'image/png' });
  const pastedSyntheticImage = extractBinaryFile({ files: [syntheticImage] }, 'pasted');
  assert.equal(pastedSyntheticImage.name, 'pasted image');
  assert.equal(pastedSyntheticImage.size, 2);

  const droppedImage = extractBinaryFile({ files: [syntheticImage] }, 'dropped');
  assert.equal(droppedImage, syntheticImage);

  const pastedText = extractBinaryFile({ files: [], getData: type => (type === 'text/plain' ? 'hello' : '') }, 'pasted');
  assert.equal(pastedText.name, 'pasted text');
  assert.equal(await pastedText.text(), 'hello');

  assert.equal(extractBinaryFile({ files: [], getData: () => '' }, 'pasted'), undefined);
});

test('isHtmlResponse detects HTML and XHTML Content-Type headers', () => {
  assert.equal(isHtmlResponse([['Content-Type', 'text/html']]), true);
  assert.equal(isHtmlResponse([['content-type', 'TEXT/HTML; charset=UTF-8']]), true);
  assert.equal(isHtmlResponse([['Content-Type', 'application/xhtml+xml; charset=utf-8']]), true);
  assert.equal(isHtmlResponse([['Content-Type', 'text/plain; charset=utf-8']]), false);
  assert.equal(isHtmlResponse([['Content-Type', 'application/json']]), false);
  assert.equal(isHtmlResponse([]), false);
  assert.equal(isHtmlResponse(undefined), false);
});

test('responses without a Content-Type are sniffed as JSON, text, or binary', () => {
  const encode = text => new TextEncoder().encode(text);
  assert.deepEqual(sniffResponseFormat(encode(' \r\n{"a":1}')), { format: 'json', text: ' \r\n{"a":1}' });
  assert.deepEqual(sniffResponseFormat(encode('﻿[1]')), { format: 'json', text: '[1]' });
  assert.deepEqual(sniffResponseFormat(encode('héllo')), { format: 'text', text: 'héllo' });
  assert.equal(sniffResponseFormat(encode('"just a string"')).format, 'text');
  assert.equal(sniffResponseFormat(new Uint8Array()).format, 'text');
  // A PNG signature holds a control byte; `{` followed by invalid UTF-8 is not text either.
  assert.deepEqual(sniffResponseFormat(new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])), { format: 'binary' });
  assert.equal(sniffResponseFormat(new Uint8Array([0x7b, 0xff, 0x7d])).format, 'binary');
  assert.equal(sniffResponseFormat(new Uint8Array([0x48, 0x00, 0x49]).buffer).format, 'binary');
});
