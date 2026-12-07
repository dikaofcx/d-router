const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');

const source = fs.readFileSync(path.join(__dirname, 'alerts-dashboard.js'), 'utf8');
const browserWindow = {};
vm.runInNewContext(source, { window: browserWindow, Date, Number, String, Math, Array, Object, Set });
const alerts = browserWindow.DRouterAlertsDashboard;

const providers = [{
  id: 'lane-1', name: 'Primary', enabled: true,
  quota_status: { limit: 100, remaining: 20, updated_at: '2026-12-07T03:00:00.000Z' },
}];

test('quota warning triggers at the configured remaining-percent boundary', () => {
  const result = alerts.buildAlerts({ providers });
  assert.equal(result.length, 1);
  assert.equal(result[0].id, 'quota:lane-1');
  assert.equal(result[0].severity, 'warning');
  assert.match(result[0].detail, /20 of 100 units remaining \(20%\)/);
  assert.equal(result[0].observedAt, '2026-12-07T03:00:00.000Z');
});

test('zero remaining quota is critical and fully available quota is quiet', () => {
  const result = alerts.buildAlerts({ providers: [
    { id: 'empty', name: 'Empty', enabled: true, quota_status: { limit: 100, remaining: 0 } },
    { id: 'full', name: 'Full', enabled: true, quota_status: { limit: 100, remaining: 100 } },
  ] });
  assert.equal(result.length, 1);
  assert.equal(result[0].id, 'quota:empty');
  assert.equal(result[0].severity, 'critical');
});

test('budget alert respects its threshold and becomes critical at the limit', () => {
  const warning = alerts.buildAlerts({
    budgetMonth: '2026-12',
    budgetSummary: { spend: 80, budget: 100, percent: 80 },
  });
  assert.equal(warning.length, 1);
  assert.equal(warning[0].id, 'budget:2026-12');
  assert.equal(warning[0].severity, 'warning');
  assert.match(warning[0].detail, /\$80\.00 of \$100\.00/);

  const exceeded = alerts.buildAlerts({ budgetSummary: { spend: 105, budget: 100, percent: 105 } });
  assert.equal(exceeded[0].severity, 'critical');
});

test('cost spike alerts require a complete 3-day baseline and exceed the selected multiplier', () => {
  const dailySpend = [
    { date: '2026-12-01', requests: 2, estimated_cost_usd: 2 },
    { date: '2026-12-02', requests: 3, estimated_cost_usd: 2 },
    { date: '2026-12-03', requests: 1, estimated_cost_usd: 2 },
    { date: '2026-12-07', requests: 4, estimated_cost_usd: 4.1 },
  ];
  const result = alerts.buildAlerts({ dailySpend, todayUtc: '2026-12-07' });
  assert.equal(result.length, 1);
  assert.equal(result[0].id, 'cost-spike:2026-12-07');
  assert.equal(result[0].category, 'cost');
  assert.equal(result[0].severity, 'warning');
  assert.match(result[0].detail, /\$4\.10 \(2\.0× the \$2\.00 average across 3 prior usage days\)/);

  const atBoundary = alerts.buildAlerts({
    dailySpend: [...dailySpend.slice(0, 3), { ...dailySpend[3], estimated_cost_usd: 4 }],
    todayUtc: '2026-12-07',
  });
  assert.equal(atBoundary.length, 0);
});

test('cost spike alert respects 3x, off, minimum history, date window, and unknown costs', () => {
  const dailySpend = [
    { date: '2026-11-30', requests: 2, estimated_cost_usd: 100 },
    { date: '2026-12-01', requests: 1, estimated_cost_usd: 2 },
    { date: '2026-12-02', requests: 1, estimated_cost_usd: 2 },
    { date: '2026-12-03', requests: 1, estimated_cost_usd: 2 },
    { date: '2026-12-07', requests: 1, estimated_cost_usd: 5 },
  ];
  assert.equal(alerts.buildAlerts({ dailySpend, todayUtc: '2026-12-07', preferences: { costSpikeMultiplier: 3 } }).length, 0);
  assert.equal(alerts.buildAlerts({ dailySpend, todayUtc: '2026-12-07', preferences: { costSpikeMultiplier: 0 } }).length, 0);
  assert.equal(alerts.buildAlerts({ dailySpend: [dailySpend[1], dailySpend[2], dailySpend[4]], todayUtc: '2026-12-07' }).length, 0);
  assert.equal(alerts.buildAlerts({ dailySpend: [...dailySpend.slice(1, 3), { date: '2026-12-04', estimated_cost_usd: null }, dailySpend[4]], todayUtc: '2026-12-07' }).length, 0);
  assert.equal(alerts.buildAlerts({ dailySpend: [...dailySpend.slice(0, 4), { ...dailySpend[4], estimated_cost_usd: null }], todayUtc: '2026-12-07' }).length, 0);
});

test('unknown spend, absent quota limits, and invalid headers do not create false alerts', () => {
  const result = alerts.buildAlerts({
    providers: [
      { id: 'missing', name: 'Missing', enabled: true, quota_status: { remaining: 2 } },
      { id: 'invalid', name: 'Invalid', enabled: true, quota_status: { limit: 'bad', remaining: 0 } },
      { id: 'quiet', name: 'Quiet', enabled: false, quota_status: { limit: 100, remaining: 0 } },
    ],
    budgetSummary: { spend: null, budget: 100, percent: null },
  });
  assert.equal(result.length, 0);
});

test('provider and account cooldowns alert only while enabled and severity follows repeated failures', () => {
  const result = alerts.buildAlerts({ providers: [{
    id: 'lane', name: 'Lane', enabled: true,
    cooldown_remaining_seconds: 10, consecutive_failures: 3,
    accounts: [
      { id: 'account-a', name: 'Account A', enabled: true, cooldown_remaining_seconds: 5, consecutive_failures: 1 },
      { id: 'account-b', name: 'Account B', enabled: false, cooldown_remaining_seconds: 20, consecutive_failures: 4 },
    ],
  }] });
  assert.equal(result.length, 2);
  assert.deepEqual(Array.from(result, (item) => item.id).sort(), ['account-cooldown:lane:account-a', 'provider-cooldown:lane']);
  assert.equal(result.find((item) => item.id === 'provider-cooldown:lane').severity, 'critical');
  assert.equal(result.find((item) => item.id.startsWith('account-cooldown:')).severity, 'warning');
});

test('acknowledgement counts render and provider-controlled text is escaped', () => {
  const items = alerts.buildAlerts({ providers: [{
    id: 'lane', name: '<img src=x onerror=alert(1)>', enabled: true,
    quota_status: { limit: 10, remaining: 1 },
  }] });
  const dashboard = alerts.renderAlerts(items, [items[0].id]);
  assert.equal(dashboard.totalCount, 1);
  assert.equal(dashboard.acknowledgedCount, 1);
  assert.equal(dashboard.unacknowledgedCount, 0);
  assert.match(dashboard.rows, /&lt;img src=x onerror=alert\(1\)&gt;/);
  assert.doesNotMatch(dashboard.rows, /<img/);
  assert.match(dashboard.rows, /Reopen/);
});

test('webhook payload contains only alert metadata and caps a batch at 25', () => {
  const alert = {
    id: 'quota:p1', category: 'quota', severity: 'warning', title: 'Low quota',
    detail: 'Provider has 5 units left.', observedAt: '2026-12-07T00:00:00Z',
    request_body: 'must not be sent', api_key: 'must not be sent',
  };
  const payload = alerts.buildWebhookPayload([alert]);
  assert.deepEqual(Object.keys(payload), ['alerts']);
  assert.deepEqual(JSON.parse(JSON.stringify(payload.alerts[0])), {
    id: 'quota:p1', category: 'quota', severity: 'warning', title: 'Low quota',
    detail: 'Provider has 5 units left.', observed_at: '2026-12-07T00:00:00Z',
  });
  assert.equal(alerts.buildWebhookPayload(Array(30).fill(alert)).alerts.length, 25);
});

test('acknowledgements are deduplicated and cleared when an alert is no longer active', () => {
  const current = [{ id: 'quota:lane' }];
  assert.deepEqual(
    JSON.parse(JSON.stringify(alerts.pruneAcknowledged(['quota:lane', 'quota:lane', 'budget:old'], current))),
    ['quota:lane'],
  );
  assert.deepEqual(JSON.parse(JSON.stringify(alerts.pruneAcknowledged(['quota:lane'], []))), []);
});

test('empty alert center reports no active alerts', () => {
  const dashboard = alerts.renderAlerts([]);
  assert.equal(dashboard.totalCount, 0);
  assert.equal(dashboard.unacknowledgedCount, 0);
  assert.match(dashboard.rows, /No active alerts/);
});
