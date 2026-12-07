const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');

const source = fs.readFileSync(path.join(__dirname, 'quota-dashboard.js'), 'utf8');
const browserWindow = {};
vm.runInNewContext(source, { window: browserWindow, Date, Number, String, Math, Array, Object });
const { buildDashboard } = browserWindow.DRouterQuotaDashboard;
const now = Date.parse('2026-12-07T03:00:00.000Z');

test('summarizes reported quota, reset, retry, and active cooldown', () => {
  const result = buildDashboard([{
    name: 'Local test lane', tier: 'cheap', priority: 2, enabled: true,
    cooldown_remaining_seconds: 75,
    quota_status: {
      remaining: 83, limit: 120,
      reset_at: new Date(now + 65_000).toISOString(),
      retry_after_at: new Date(now + 12_000).toISOString(),
      updated_at: new Date(now - 5_000).toISOString(),
    },
  }], now);

  assert.equal(result.providerCount, 1);
  assert.equal(result.reportedCount, 1);
  assert.equal(result.cooldownCount, 1);
  assert.match(result.rows[0], /Local test lane/);
  assert.match(result.rows[0], /83 \/ 120/);
  assert.match(result.rows[0], /reset 1m 5s/);
  assert.match(result.rows[0], /retry 12s/);
  assert.match(result.rows[0], /Cooling · 1m 15s/);
});

test('keeps providers without standard quota headers visible as no snapshot', () => {
  const result = buildDashboard([{ name: 'No headers', enabled: false, tier: 'free' }], now);

  assert.equal(result.providerCount, 1);
  assert.equal(result.reportedCount, 0);
  assert.equal(result.cooldownCount, 0);
  assert.match(result.rows[0], /No snapshot/);
  assert.match(result.rows[0], /Not reported/);
  assert.match(result.rows[0], /Disabled/);
});

test('escapes provider-controlled text and treats invalid dates as missing', () => {
  const result = buildDashboard([{
    name: '<img src=x onerror=alert(1)>', enabled: true,
    quota_status: { remaining: 'bad', reset_at: 'not-a-date', updated_at: 'invalid' },
  }], now);

  assert.equal(result.reportedCount, 0);
  assert.match(result.rows[0], /&lt;img src=x onerror=alert\(1\)&gt;/);
  assert.doesNotMatch(result.rows[0], /<img/);
  assert.match(result.rows[0], /— \/ —/);
  assert.match(result.rows[0], /Not reported/);
});

test('returns empty counts and rows for an empty or invalid provider list', () => {
  assert.deepEqual(JSON.parse(JSON.stringify(buildDashboard([], now))), {
    providerCount: 0, reportedCount: 0, cooldownCount: 0, rows: [],
  });
  assert.equal(buildDashboard(null, now).rows.length, 0);
});
