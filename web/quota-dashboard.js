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
    const sources = lanes.flatMap((provider) => [
      { provider, account: null },
      ...(Array.isArray(provider.accounts) ? provider.accounts.map((account) => ({ provider, account })) : []),
    ]);
    const statusOf = (source) => source.account
      ? (source.account.quota_status || {})
      : (source.provider.quota_status || {});
    const reported = (source) => {
      const updatedAt = statusOf(source).updated_at;
      return typeof updatedAt === 'string' && Number.isFinite(Date.parse(updatedAt));
    };
    const cooldownOf = (source) => Number((source.account || source.provider).cooldown_remaining_seconds || 0) > 0;
    const reportedCount = sources.filter(reported).length;
    const cooldownCount = sources.filter(cooldownOf).length;
    const rows = sources.map((source) => {
      const { provider, account } = source;
      const status = statusOf(source);
      const subject = account || provider;
      const state = quotaState(subject);
      const remaining = status.remaining == null ? '—' : formatCount(status.remaining);
      const limit = status.limit == null ? '—' : formatCount(status.limit);
      const reset = deadline(status.reset_at, now);
      const retry = deadline(status.retry_after_at, now);
      const deadlines = [reset && `reset ${reset}`, retry && `retry ${retry}`].filter(Boolean);
      const tier = escapeHtml(provider.tier || 'unknown');
      const name = account?.name || provider.name || 'Unnamed provider';
      const kind = account ? `Account · ${provider.name || 'Unnamed provider'}` : `Provider lane · ${tier} · priority ${Number(provider.priority || 0)}`;
      const accountState = account ? { ...state, label: state.label === 'Enabled' ? 'Available' : state.label } : state;
      const observed = reported(source) ? new Date(status.updated_at).toLocaleString() : 'No snapshot';
      return `<tr><td><strong>${escapeHtml(name)}</strong><small>${escapeHtml(kind)}</small></td><td><span class="quota-state ${state.className}">${escapeHtml(accountState.label)}</span></td><td class="quota-number">${remaining} / ${limit}</td><td>${deadlines.length ? escapeHtml(deadlines.join(' · ')) : 'Not reported'}</td><td>${escapeHtml(observed)}</td></tr>`;
    });
    return { providerCount: lanes.length, reportedCount, cooldownCount, rows };
  }

  root.DRouterQuotaDashboard = Object.freeze({ buildDashboard });
})(typeof window === 'undefined' ? globalThis : window);
