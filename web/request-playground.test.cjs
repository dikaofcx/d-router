const test = require('node:test');
const assert = require('node:assert/strict');
const playground = require('./request-playground.js');

test('request includes the selected model and only non-empty system/user messages', () => {
  assert.deepEqual(playground.buildRequest({
    model: '  fast-chat ',
    systemPrompt: '  Be concise.  ',
    userMessage: '  Reply with OK.  ',
  }), {
    model: 'fast-chat',
    messages: [
      { role: 'system', content: 'Be concise.' },
      { role: 'user', content: 'Reply with OK.' },
    ],
  });
  assert.deepEqual(playground.buildRequest({ model: 'fast-chat', userMessage: 'Hello' }), {
    model: 'fast-chat',
    messages: [{ role: 'user', content: 'Hello' }],
  });
});

test('request validation rejects a missing model or blank prompt', () => {
  assert.throws(() => playground.buildRequest({ userMessage: 'Hello' }), /Choose an active model route/);
  assert.throws(() => playground.buildRequest({ model: 'fast-chat', userMessage: '  ' }), /Enter a message/);
});

test('successful response parses text and reported token counts', () => {
  const result = playground.parseResponse(200, JSON.stringify({
    choices: [{ message: { content: 'Hello from the route.' } }],
    usage: { prompt_tokens: 7, completion_tokens: 5 },
  }), 42.3);
  assert.deepEqual(result, {
    ok: true,
    status: 200,
    elapsedMs: 42,
    content: 'Hello from the route.',
    promptTokens: 7,
    completionTokens: 5,
  });
});

test('successful response supports text blocks and leaves missing usage unavailable', () => {
  const result = playground.parseResponse(200, JSON.stringify({
    choices: [{ message: { content: [{ type: 'text', text: 'First' }, { type: 'text', text: 'Second' }] } }],
  }));
  assert.equal(result.content, 'First\nSecond');
  assert.equal(result.promptTokens, null);
  assert.equal(result.completionTokens, null);
});

test('API errors prefer the structured message and malformed errors remain readable', () => {
  const structured = playground.parseResponse(404, JSON.stringify({ error: { message: 'No route for model.' } }), 9);
  assert.equal(structured.ok, false);
  assert.equal(structured.content, 'No route for model.');
  const malformed = playground.parseResponse(502, 'Upstream unavailable');
  assert.equal(malformed.content, 'Upstream unavailable');
});
