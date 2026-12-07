(function (root) {
  'use strict';

  function escapeHtml(value) {
    return String(value ?? '').replace(/[&<>"']/g, (character) => ({
      '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;',
    })[character]);
  }

  function formatCount(value) {
    if (value == null || value === '') return '—';
    const number = Number(value);
    return Number.isFinite(number) ? number.toLocaleString('en-US') : '—';
  }

  function formatDuration(seconds) {
    const value = Math.max(0, Math.ceil(Number(seconds) || 0));
    if (value < 60) return `${value}s`;
    if (value < 3600) return `${Math.floor(value / 60)}m ${value % 60}s`;
    return `${Math.floor(value / 3600)}h ${Math.floor((value % 3600) / 60)}m`;
  }

  function deadline(value, now) {
    const timestamp = Date.parse(value);
    if (!Number.isFinite(timestamp)) return null;
    const seconds = Math.ceil((timestamp - now) / 1000);
    return seconds <= 0 ? 'window ended' : formatDuration(seconds);
  }

  function quotaState(provider) {
    const cooldown = Number(provider.cooldown_remaining_seconds || 0);
    if (Number.isFinite(cooldown) && cooldown > 0) {
      return { label: `Cooling · ${formatDuration(cooldown)}`, className: 'cooldown' };
    }
    return provider.enabled
      ? { label: 'Enabled', className: 'enabled' }
      : { label: 'Disabled', className: 'disabled' };
  }

  function buildDashboard(providers, now = Date.now()) {
    const lanes = Array.isArray(providers) ? providers : [];
    const reported = (provider) => {
      const updatedAt = provider.quota_status?.updated_at;
      return typeof updatedAt === 'string' && Number.isFinite(Date.parse(updatedAt));
    };
    const reportedCount = lanes.filter(reported).length;
    const cooldownCount = lanes.filter((provider) => Number(provider.cooldown_remaining_seconds || 0) > 0).length;
    const rows = lanes.map((provider) => {
      const status = provider.quota_status || {};
      const state = quotaState(provider);
      const remaining = status.remaining == null ? '—' : formatCount(status.remaining);
      const limit = status.limit == null ? '—' : formatCount(status.limit);
      const reset = deadline(status.reset_at, now);
      const retry = deadline(status.retry_after_at, now);
      const deadlines = [reset && `reset ${reset}`, retry && `retry ${retry}`].filter(Boolean);
      const seen = reported(provider) ? new Date(status.updated_at).toLocaleString() : 'No snapshot';
      const tier = escapeHtml(provider.tier || 'unknown');
      return `<tr><td><strong>${escapeHtml(provider.name || 'Unnamed provider')}</strong><small>${tier} · priority ${Number(provider.priority || 0)}</small></td><td><span class="quota-state ${state.className}">${escapeHtml(state.label)}</span></td><td class="quota-number">${remaining} / ${limit}</td><td>${deadlines.length ? escapeHtml(deadlines.join(' · ')) : 'Not reported'}</td><td>${escapeHtml(seen)}</td></tr>`;
    });
    return { providerCount: lanes.length, reportedCount, cooldownCount, rows };
  }

  root.DRouterQuotaDashboard = Object.freeze({ buildDashboard });
})(typeof window === 'undefined' ? globalThis : window);
