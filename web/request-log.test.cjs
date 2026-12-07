const assert = require('node:assert/strict');
const test = require('node:test');
const { filterEvents, filterGroups, groupEvents, toCsv } = require('./request-log.js');

const now = Date.parse('2026-12-07T00:00:00.000Z');
const records = [
  {
    request_id: 'req-new-1234', at: new Date(now - 20 * 60_000).toISOString(),
    model: 'chat-fast', provider: 'Northstar', outcome: 'success', http_status: 200,
    input_tokens: 12, output_tokens: 8, duration_ms: 340,
  },
  {
    request_id: 'req-old-5678', at: new Date(now - 3 * 60 * 60_000).toISOString(),
    model: 'chat-safe', provider: 'West', outcome: 'failed', http_status: 503,
    input_tokens: 0, output_tokens: 0, duration_ms: 912,
  },
];

test('filters records consistently by search, outcome, and selected time window', () => {
  assert.deepEqual(filterEvents(records, { query: 'north', outcome: 'all', period: 'all' }, now), [records[0]]);
  assert.deepEqual(filterEvents(records, { query: '', outcome: 'failed', period: 'all' }, now), [records[1]]);
  assert.deepEqual(filterEvents(records, { query: '', outcome: 'all', period: '1h' }, now), [records[0]]);
  assert.deepEqual(filterEvents(records, { query: '503', outcome: 'failed', period: '24h' }, now), [records[1]]);
  assert.deepEqual(filterEvents(records, { query: 'no-match', outcome: 'all', period: 'all' }, now), []);
});

test('groups failover attempts in order and filters by overall request outcome', () => {
  const events = [
    {
      ...records[0], request_id: 'trace-1', attempt_index: 2, provider: 'Backup', account_name: 'backup-account',
      upstream_model: 'model-b', duration_ms: 300,
    },
    {
      ...records[1], request_id: 'trace-1', attempt_index: 1, provider: 'Primary', account_name: 'primary-account',
      upstream_model: 'model-a', failure_kind: 'http_error', duration_ms: 120,
    },
  ];
  const [group] = groupEvents(events);
  assert.deepEqual(group.attempts.map((attempt) => attempt.attempt_index), [1, 2]);
  assert.equal(group.outcome, 'success');
  assert.equal(group.provider, 'Primary → Backup');
  assert.equal(group.duration_ms, 420);
  assert.equal(filterGroups([group], { query: 'backup-account', outcome: 'success', period: 'all' }, now).length, 1);
  assert.equal(filterGroups([group], { query: '', outcome: 'failed', period: 'all' }, now).length, 0);
});

test('exports metadata headers, token totals, quoted commas, and CRLF rows', () => {
  const csv = toCsv([{ ...records[0], provider: 'Northstar, "Fast"' }]);
  assert.ok(csv.startsWith('\uFEFF"attempt_index","timestamp","request_id","model","provider","provider_id","account_name","upstream_model","outcome","http_status","failure_kind","input_tokens","output_tokens","total_tokens","duration_ms"\r\n'));
  assert.ok(csv.includes('"Northstar, ""Fast"""'));
  assert.ok(csv.includes('"12","8","20","340"'));
  assert.equal(csv.split('\r\n').length, 2);
});

test('prefixes spreadsheet formula-like metadata so exported CSV opens as plain text', () => {
  const csv = toCsv([{ ...records[0], model: '=HYPERLINK("https://evil.test")' }]);
  assert.ok(csv.includes("'=HYPERLINK("));
  assert.ok(!csv.includes(',"=HYPERLINK'));
});

test('exports an empty result as a header-only CSV', () => {
  const csv = toCsv([]);
  assert.match(csv, /^\uFEFF"attempt_index","timestamp","request_id","model","provider","provider_id","account_name","upstream_model","outcome","http_status","failure_kind","input_tokens","output_tokens","total_tokens","duration_ms"$/);
});
