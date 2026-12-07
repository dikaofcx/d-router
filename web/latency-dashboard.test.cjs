const assert = require('node:assert/strict');
const test = require('node:test');
const { formatDuration, renderRows } = require('./latency-dashboard.js');

test('formats milliseconds and seconds without hiding unavailable values', () => {
  assert.equal(formatDuration(42), '42 ms');
  assert.equal(formatDuration(1234), '1.23 s');
  assert.equal(formatDuration(12500), '12.5 s');
  assert.equal(formatDuration(null), '—');
  assert.equal(formatDuration(Number.NaN), '—');
});

test('renders safe provider/model names, sample counts, and success rates', () => {
  const html = renderRows([{
    name: '<script>alert("x")</script>', attempts: 12, latency_samples: 10,
    success_rate_percent: 91.666, p50_ms: 180, p95_ms: 1250,
  }]);
  assert.ok(html.includes('&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt;'));
  assert.ok(!html.includes('<script>'));
  assert.ok(html.includes('12 attempts · 10 measured'));
  assert.ok(html.includes('91.7%'));
  assert.ok(html.includes('180 ms'));
  assert.ok(html.includes('1.25 s'));
  assert.ok(html.includes('class="warn"'));
});

test('keeps rows with zero measured durations visible and distinguishes missing percentiles', () => {
  const html = renderRows([{
    name: 'Legacy provider', attempts: 3, latency_samples: 0,
    success_rate_percent: 100, p50_ms: null, p95_ms: null,
  }]);
  assert.ok(html.includes('3 attempts · 0 measured'));
  assert.equal((html.match(/—/g) || []).length, 2);
});

test('empty or malformed result collections show a useful empty state', () => {
  assert.match(renderRows([]), /No observed attempts in this period/);
  assert.match(renderRows(null), /colspan="4"/);
});
