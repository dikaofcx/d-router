const assert = require('node:assert/strict');
const test = require('node:test');
const { PROVIDER_PRESETS, applyPreset } = require('./provider-presets.js');

test('the preset catalog offers the Vercel AI Gateway with its documented endpoint', () => {
  const vercel = PROVIDER_PRESETS.find((preset) => preset.id === 'vercel-ai-gateway');
  assert.ok(vercel);
  assert.equal(vercel.name, 'Vercel AI Gateway');
  assert.equal(vercel.baseUrl, 'https://ai-gateway.vercel.sh/v1');
  assert.equal(vercel.format, 'open_ai');
  assert.match(vercel.description, /anthropic\/claude-sonnet-4\.5/);
  assert.ok(PROVIDER_PRESETS.length >= 15);
  assert.equal(new Set(PROVIDER_PRESETS.map((preset) => preset.id)).size, PROVIDER_PRESETS.length);
  for (const preset of PROVIDER_PRESETS) {
    assert.match(preset.icon, /^\/assets\/icons\/[a-z0-9-]+\.svg$/);
    assert.ok(preset.baseUrl.startsWith('http'));
  }
});

test('applying a preset returns the fields the provider form needs', () => {
  const vercel = PROVIDER_PRESETS.find((preset) => preset.id === 'vercel-ai-gateway');
  const fields = applyPreset(vercel);
  assert.deepEqual(
    { name: fields.name, base_url: fields.base_url, format: fields.format },
    { name: 'Vercel AI Gateway', base_url: 'https://ai-gateway.vercel.sh/v1', format: 'open_ai' },
  );
  assert.equal(fields.note, vercel.description);
});

test('a custom endpoint applies no preset', () => {
  assert.equal(applyPreset(null), null);
  assert.equal(applyPreset(undefined), null);
});
