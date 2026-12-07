const test = require('node:test');
const assert = require('node:assert/strict');
const clientSetup = require('./client-setup.js');
const modelCatalog = require('./model-catalog.js');

test('API base URL trims trailing slashes and targets the supported v1 API', () => {
  assert.equal(clientSetup.apiBaseUrl('http://127.0.0.1:20128/'), 'http://127.0.0.1:20128/v1');
  assert.equal(clientSetup.apiBaseUrl(''), '/v1');
});

test('model choices include only ready provider and combo routes', () => {
  const providers = [
    { id: 'p1', name: 'Primary', enabled: true, models: [{ alias: 'fast', upstream: 'vendor-fast' }] },
    { id: 'p2', name: 'Offline', enabled: false, models: [{ alias: 'offline', upstream: 'vendor-offline' }] },
  ];
  const combos = [
    { id: 'c1', name: 'reliable', strategy: 'round_robin', targets: [{ provider_id: 'p1', model_alias: 'fast' }] },
    { id: 'c2', name: 'unavailable', strategy: 'sequential', targets: [{ provider_id: 'p2', model_alias: 'offline' }] },
  ];
  assert.deepEqual(clientSetup.availableModels(providers, combos, modelCatalog), [
    { name: 'fast', kind: 'provider' },
    { name: 'reliable', kind: 'combo' },
  ]);
});

test('model options are escaped and retain a selected model', () => {
  const html = clientSetup.renderModelOptions([{ name: '<img src=x>', kind: 'provider' }], '<img src=x>');
  assert.match(html, /&lt;img src=x&gt;/);
  assert.match(html, /selected/);
  assert.doesNotMatch(html, /<img/);
  assert.equal(clientSetup.renderModelOptions([]), '<option value="">No active model routes</option>');
});

test('cURL snippet uses the active model, Bearer placeholder, and safely quoted payload', () => {
  const snippet = clientSetup.buildSnippet('curl', 'http://127.0.0.1:20128/', 'fast-chat');
  assert.match(snippet, /D_ROUTER_BASE_URL='http:\/\/127\.0\.0\.1:20128\/v1'/);
  assert.match(snippet, /Authorization: Bearer \$D_ROUTER_API_KEY/);
  assert.match(snippet, /YOUR_CLIENT_API_KEY/);
  assert.match(snippet, /"model":"fast-chat"/);
  assert.match(snippet, /chat\/completions/);
  assert.doesNotMatch(snippet, /sk-[A-Za-z0-9_-]{12,}/);
});

test('cURL model text containing apostrophes is shell-quoted instead of breaking the command', () => {
  const snippet = clientSetup.buildSnippet('curl', 'http://localhost:20128', "model's-name");
  assert.match(snippet, /model'"'"'s-name/);
});

test('Python snippet uses the OpenAI SDK, endpoint, selected route, and environment key', () => {
  const snippet = clientSetup.buildSnippet('python', 'https://router.example', 'balanced-chat');
  assert.match(snippet, /from openai import OpenAI/);
  assert.match(snippet, /base_url="https:\/\/router\.example\/v1"/);
  assert.match(snippet, /api_key=os\.environ\["D_ROUTER_API_KEY"\]/);
  assert.match(snippet, /model="balanced-chat"/);
  assert.doesNotMatch(snippet, /YOUR_CLIENT_API_KEY|sk-[A-Za-z0-9_-]{12,}/);
});

test('snippet generation rejects missing models and unknown formats clearly', () => {
  assert.throws(() => clientSetup.buildSnippet('curl', 'http://localhost:20128', ''), /Choose an active model route/);
  assert.throws(() => clientSetup.buildSnippet('claude', 'http://localhost:20128', 'fast'), /Choose cURL or the OpenAI Python SDK/);
});
