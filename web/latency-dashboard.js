(function (root, factory) {
  'use strict';
  const api = factory();
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.DRouterLatencyDashboard = api;
})(typeof window === 'undefined' ? globalThis : window, function () {
  'use strict';
  function escapeHtml(value) {
    return String(value ?? '').replace(/[&<>"']/g, (character) => ({
      '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;',
    })[character]);
  }
  function formatDuration(value) {
    if (value == null || !Number.isFinite(Number(value)) || Number(value) < 0) return '—';
    const milliseconds = Number(value);
    if (milliseconds >= 1000) return `${(milliseconds / 1000).toFixed(milliseconds >= 10_000 ? 1 : 2)} s`;
    return `${Math.round(milliseconds)} ms`;
  }
  function renderRows(items) {
    const rows = Array.isArray(items) ? items : [];
    if (!rows.length) return '<tr><td colspan="4" class="table-empty">No observed attempts in this period.</td></tr>';
    return rows.map((row) => {
      const attempts = Number(row.attempts);
      const samples = Number(row.latency_samples);
      const rate = Number(row.success_rate_percent);
      const safeAttempts = Number.isFinite(attempts) && attempts >= 0 ? attempts.toLocaleString() : '0';
      const safeSamples = Number.isFinite(samples) && samples >= 0 ? samples.toLocaleString() : '0';
      const safeRate = Number.isFinite(rate) ? `${rate.toFixed(1)}%` : '—';
      const rateClass = Number.isFinite(rate) && rate < 95 ? 'warn' : 'good';
      const name = escapeHtml(row.name || 'Unknown');
      return `<tr><td title="${name}">${name}<small>${safeAttempts} attempts · ${safeSamples} measured</small></td><td class="${rateClass}">${safeRate}</td><td>${formatDuration(row.p50_ms)}</td><td>${formatDuration(row.p95_ms)}</td></tr>`;
    }).join('');
  }
  return Object.freeze({ formatDuration, renderRows });
});
