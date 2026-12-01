import { afterEach, test } from 'node:test';
import assert from 'node:assert/strict';
import { createProcessingIndicators } from './processing-indicators.js';

let restoreDom = () => {};
afterEach(() => {
  restoreDom();
  restoreDom = () => {};
});

function setupDom() {
  const previousDocument = globalThis.document;
  const previousWindow = globalThis.window;

  const makeElement = (extras = {}) => ({
    hidden: false,
    disabled: false,
    inert: false,
    textContent: '',
    style: {
      setProperty() {},
      removeProperty() {},
    },
    dataset: {},
    classList: {
      toggle() {},
    },
    isConnected: true,
    addEventListener() {},
    setAttribute() {},
    removeAttribute() {},
    focus() {},
    contains() { return false; },
    closest() { return null; },
    querySelector() { return null; },
    ...extras,
  });

  const label = makeElement({ textContent: 'Parsing document' });
  const abortButton = makeElement();
  const actions = makeElement();
  abortButton.closest = () => actions;
  const fill = makeElement();
  const bar = makeElement({ firstElementChild: fill });
  const spinner = makeElement();
  const overlay = makeElement({
    hidden: true,
    querySelector: (selector) => (selector === '.processing-spinner' ? spinner : null),
  });
  const parsingAttributes = { 'aria-live': 'off' };
  const parsing = makeElement({
    hidden: true,
    attributes: parsingAttributes,
    setAttribute(name, value) { parsingAttributes[name] = value; },
    querySelector: (selector) => (selector === '.visually-hidden' ? label : null),
  });
  const elements = {
    'document-loading': overlay,
    'loading-title': makeElement(),
    'loading-progress': makeElement(),
    'loading-size': makeElement(),
    'loading-progress-bar': bar,
    'abort-loading': abortButton,
    'parser-busy': parsing,
  };

  globalThis.document = {
    activeElement: null,
    body: makeElement(),
    getElementById: (id) => elements[id] ?? null,
    querySelector: () => null,
    querySelectorAll: () => [],
  };
  globalThis.window = {
    addEventListener() {},
  };

  restoreDom = () => {
    globalThis.document = previousDocument;
    globalThis.window = previousWindow;
  };
  return { overlay, parsing, label };
}

test('indenting indicator shares top-right spinner and updates accessible label', () => {
  const { parsing, label } = setupDom();
  const indicators = createProcessingIndicators(() => {});

  assert.equal(parsing.hidden, true);
  assert.equal(parsing.attributes['aria-live'], 'off');

  indicators.indenting(true);
  assert.equal(parsing.hidden, false);
  assert.equal(parsing.attributes['aria-live'], 'polite');
  assert.equal(label.textContent, 'Indenting pasted content');

  // Handoff to parser busy keeps the spinner visible without flickering off.
  indicators.parsing(true);
  indicators.indenting(false);
  assert.equal(parsing.hidden, false);
  assert.equal(parsing.attributes['aria-live'], 'off');
  assert.equal(label.textContent, 'Parsing document');

  indicators.parsing(false);
  assert.equal(parsing.hidden, true);
  assert.equal(parsing.attributes['aria-live'], 'off');

  // Loading overlay hides the background corner spinner while visible.
  indicators.indenting(true);
  indicators.loading({ name: 'big.json5', bytes: 0, abortable: true });
  assert.equal(parsing.hidden, true);
  assert.equal(parsing.attributes['aria-live'], 'off');
  indicators.loading(null);
  assert.equal(parsing.hidden, false);
  assert.equal(parsing.attributes['aria-live'], 'polite');
  assert.equal(label.textContent, 'Indenting pasted content');
});

test('undo/redo replay indicators share top-right spinner and respect blocking overlays', () => {
  const { parsing, label } = setupDom();
  const indicators = createProcessingIndicators(() => {});

  assert.equal(parsing.hidden, true);
  assert.equal(parsing.attributes['aria-live'], 'off');

  indicators.replaying('undo');
  assert.equal(parsing.hidden, false);
  assert.equal(parsing.attributes['aria-live'], 'polite');
  assert.equal(label.textContent, 'Undoing changes');

  // Handoff to parser busy keeps the spinner visible without flickering off.
  indicators.parsing(true);
  indicators.replaying('');
  assert.equal(parsing.hidden, false);
  assert.equal(parsing.attributes['aria-live'], 'off');
  assert.equal(label.textContent, 'Parsing document');

  indicators.parsing(false);
  assert.equal(parsing.hidden, true);

  // Redo label and blocking overlay hiding/restoring across loading, converting, and layout.
  indicators.replaying('redo');
  assert.equal(parsing.hidden, false);
  assert.equal(parsing.attributes['aria-live'], 'polite');
  assert.equal(label.textContent, 'Redoing changes');

  indicators.converting(true);
  assert.equal(parsing.hidden, true);
  assert.equal(parsing.attributes['aria-live'], 'off');
  indicators.converting(false);
  assert.equal(parsing.hidden, false);
  assert.equal(parsing.attributes['aria-live'], 'polite');
  assert.equal(label.textContent, 'Redoing changes');

  indicators.layout(true);
  assert.equal(parsing.hidden, true);
  indicators.layout(false);
  assert.equal(parsing.hidden, false);

  indicators.loading({ name: 'big.json5', bytes: 0, abortable: true });
  assert.equal(parsing.hidden, true);
  indicators.loading(null);
  assert.equal(parsing.hidden, false);
  assert.equal(label.textContent, 'Redoing changes');

  // Unknown activity values clear the replay state.
  indicators.replaying('other');
  assert.equal(parsing.hidden, true);
  assert.equal(parsing.attributes['aria-live'], 'off');
  assert.equal(label.textContent, 'Parsing document');
});
