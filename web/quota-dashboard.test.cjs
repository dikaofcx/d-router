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

test('shows generic, request, and token windows without conflating their reset clocks', () => {
  const result = buildDashboard([{
    name: 'Vendor quota lane', enabled: true,
    quota_status: {
      remaining: 3, limit: 10,
      reset_at: new Date(now + 120_000).toISOString(),
      requests: { remaining: 40, limit: 100, reset_at: new Date(now + 45_000).toISOString() },
      tokens: { remaining: 1_250, limit: 5_000, reset_at: new Date(now + 90_000).toISOString() },
      updated_at: new Date(now - 1_000).toISOString(),
    },
  }], now);

  assert.match(result.rows[0], /Generic 3 \/ 10/);
  assert.match(result.rows[0], /Requests 40 \/ 100/);
  assert.match(result.rows[0], /Tokens 1,250 \/ 5,000/);
  assert.match(result.rows[0], /reset 2m/);
  assert.match(result.rows[0], /requests reset 45s/);
  assert.match(result.rows[0], /tokens reset 1m 30s/);
});

test('shows project, input/output, priority scopes, workspace identity, and separate reset clocks', () => {
  const result = buildDashboard([{
    name: 'Scoped quota lane', enabled: true,
    quota_status: {
      project_tokens: { remaining: 57_000, limit: 60_000, reset_at: new Date(now + 3_000).toISOString() },
      input_tokens: { remaining: 12_000, limit: 40_000, reset_at: new Date(now + 120_000).toISOString() },
      output_tokens: { remaining: 3_000, limit: 8_000, reset_at: new Date(now + 180_000).toISOString() },
      priority_input_tokens: { remaining: 19_000, limit: 20_000, reset_at: new Date(now + 60_000).toISOString() },
      priority_output_tokens: { remaining: 750, reset_at: new Date(now + 240_000).toISOString() },
      workspace_id: '<workspace-123>',
      updated_at: new Date(now - 1_000).toISOString(),
    },
  }], now);

  assert.match(result.rows[0], /Project tokens 57,000 \/ 60,000/);
  assert.match(result.rows[0], /Input tokens 12,000 \/ 40,000/);
  assert.match(result.rows[0], /Output tokens 3,000 \/ 8,000/);
  assert.match(result.rows[0], /Priority input tokens 19,000 \/ 20,000/);
  assert.match(result.rows[0], /Priority output tokens 750 \/ —/);
  assert.match(result.rows[0], /Workspace &lt;workspace-123&gt;/);
  assert.match(result.rows[0], /project tokens reset 3s/);
  assert.match(result.rows[0], /input tokens reset 2m/);
  assert.match(result.rows[0], /output tokens reset 3m/);
  assert.match(result.rows[0], /priority input tokens reset 1m/);
  assert.match(result.rows[0], /priority output tokens reset 4m/);
  assert.doesNotMatch(result.rows[0], /<workspace-123>/);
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

test('marks stale quota snapshots as visible but ignored for quota routing', () => {
  const result = buildDashboard([{
    name: 'Restored provider', enabled: true,
    quota_status: {
      remaining: 0, limit: 20,
      updated_at: new Date(now - 301_000).toISOString(),
      stale: true,
    },
  }], now);

  assert.equal(result.reportedCount, 1);
  assert.match(result.rows[0], /0 \/ 20/);
  assert.match(result.rows[0], /STALE · IGNORED FOR QUOTA ROUTING/);
});

test('shows provider and account snapshots separately without inheriting provider quota', () => {
  const result = buildDashboard([{
    name: 'Shared lane', enabled: true, tier: 'cheap', priority: 1,
    quota_status: { remaining: 90, limit: 100, updated_at: new Date(now - 5_000).toISOString() },
    accounts: [
      {
        name: 'Account one', enabled: true,
        quota_status: { remaining: 3, limit: 20, updated_at: new Date(now - 2_000).toISOString() },
      },
      { name: 'Account two', enabled: true, cooldown_remaining_seconds: 35 },
    ],
  }], now);

  assert.equal(result.providerCount, 1);
  assert.equal(result.reportedCount, 2);
  assert.equal(result.cooldownCount, 1);
  assert.equal(result.rows.length, 3);
  assert.match(result.rows[0], /Shared lane/);
  assert.match(result.rows[0], /90 \/ 100/);
  assert.match(result.rows[1], /Account one/);
  assert.match(result.rows[1], /3 \/ 20/);
  assert.match(result.rows[2], /Account two/);
  assert.match(result.rows[2], /No snapshot/);
  assert.match(result.rows[2], /Cooling · 35s/);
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
