const assert = require('node:assert/strict');
const test = require('node:test');
const { buildCatalog, filterCatalog, renderRows } = require('./model-catalog.js');

const providers = [
  {
    id: 'p-a', name: 'Alpha', tier: 'cheap', priority: 2, enabled: true,
    models: [{ alias: 'fast', upstream: 'alpha-fast-v2' }],
  },
  {
    id: 'p-b', name: 'Beta', tier: 'subscription', priority: 0, enabled: false,
    cooldown_remaining_seconds: 8,
    models: [{ alias: 'smart', upstream: 'beta-smart' }],
  },
];

test('catalog merges provider model aliases and virtual combo names with safe route status', () => {
  const rows = buildCatalog(providers, [{
    name: 'balanced', strategy: 'round_robin',
    targets: [{ provider_id: 'p-a', model_alias: 'fast' }, { provider_id: 'p-b', model_alias: 'smart' }],
  }]);
  assert.equal(rows.length, 3);
  assert.equal(rows.find((row) => row.name === 'fast').statusText, 'Ready');
  assert.equal(rows.find((row) => row.name === 'smart').statusText, 'Disabled');
  assert.equal(rows.find((row) => row.name === 'balanced').statusText, 'Ready');
  assert.match(rows.find((row) => row.name === 'balanced').targetSummary, /Alpha · fast → Beta · smart/);
});

test('combo is cooling only when enabled targets exist but none are currently ready', () => {
  const rows = buildCatalog([{ ...providers[0], cooldown_remaining_seconds: 30 }], [{
    name: 'cool-chain', targets: [{ provider_id: 'p-a', model_alias: 'fast' }],
  }]);
  assert.equal(rows.find((row) => row.name === 'cool-chain').statusText, 'Cooling');
  assert.equal(rows.find((row) => row.name === 'cool-chain').status, 'cooling');
});

test('search matches alias, upstream ID, provider, and combo targets; kind filter narrows routes', () => {
  const rows = buildCatalog(providers, [{
    name: 'balanced', targets: [{ provider_id: 'p-a', model_alias: 'fast' }],
  }]);
  assert.equal(filterCatalog(rows, 'alpha-fast-v2').length, 1);
  assert.equal(filterCatalog(rows, 'alpha')[0].name, 'balanced');
  assert.equal(filterCatalog(rows, 'smart', 'provider').length, 1);
  assert.equal(filterCatalog(rows, '', 'combo').length, 1);
  assert.equal(filterCatalog(rows, 'absent').length, 0);
});

test('catalog escapes provider-controlled text and model names in rendered rows', () => {
  const rows = buildCatalog([{
    id: 'unsafe', name: '<img src=x>', tier: 'free', enabled: true,
    models: [{ alias: 'name"><script>', upstream: 'model&v=1' }],
  }], []);
  const html = renderRows(rows);
  assert.match(html, /&lt;img src=x&gt;/);
  assert.match(html, /name&quot;&gt;&lt;script&gt;/);
  assert.match(html, /model&amp;v=1/);
  assert.doesNotMatch(html, /<script>/);
});

test('missing combo providers remain visible but are never reported ready', () => {
  const rows = buildCatalog([], [{ name: 'orphan', targets: [{ provider_id: 'gone', model_alias: 'old-model' }] }]);
  assert.equal(rows[0].statusText, 'No active target');
  assert.match(rows[0].targetSummary, /Missing provider · old-model/);
});

test('paused targets remain visible but do not route; Strict never promotes a later target', () => {
  const rows = buildCatalog(providers, [
    { name: 'all-paused', targets: [{ provider_id: 'p-a', model_alias: 'fast', enabled: false }] },
    { name: 'strict-paused', strategy: 'strict', targets: [
      { provider_id: 'p-a', model_alias: 'fast', enabled: false },
      { provider_id: 'p-a', model_alias: 'fast', enabled: true },
    ] },
  ]);
  const paused = rows.find((row) => row.name === 'all-paused');
  const strict = rows.find((row) => row.name === 'strict-paused');
  assert.equal(paused.statusText, 'No active target');
  assert.match(paused.targetSummary, /Alpha · fast \(paused\)/);
  assert.equal(strict.statusText, 'No active target');
  assert.match(strict.route, /0\/2 enabled/);
});

test('Fusion catalog is not ready without two enabled panels and an enabled judge', () => {
  const rows = buildCatalog([{
    id: 'p-a', name: 'Alpha', enabled: true,
    models: [{ alias: 'panel', upstream: 'panel' }, { alias: 'judge', upstream: 'judge' }],
  }], [{
    name: 'fusion-paused', strategy: 'fusion', targets: [
      { provider_id: 'p-a', model_alias: 'panel', enabled: true },
      { provider_id: 'p-a', model_alias: 'panel', enabled: false },
      { provider_id: 'p-a', model_alias: 'judge', enabled: true },
    ],
  }]);
  const fusion = rows.find((row) => row.name === 'fusion-paused');
  assert.equal(fusion.statusText, 'No active target');
  assert.match(fusion.route, /0\/3 enabled/);
  assert.match(fusion.targetSummary, /Alpha · panel \(paused\)/);
});

test('empty catalog and empty result have distinct, escaped messages', () => {
  assert.equal(buildCatalog(null, null).length, 0);
  assert.match(renderRows([], 'No match <yet>'), /No match &lt;yet&gt;/);
});
