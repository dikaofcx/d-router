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
    const metricValue = (metric) => `${metric.remaining == null ? '—' : formatCount(metric.remaining)} / ${metric.limit == null ? '—' : formatCount(metric.limit)}`;
    const quotaSummary = (status) => {
      const dimensions = [
        status.remaining != null || status.limit != null
          ? `Generic ${metricValue(status)}` : null,
        status.requests && (status.requests.remaining != null || status.requests.limit != null)
          ? `Requests ${metricValue(status.requests)}` : null,
        status.tokens && (status.tokens.remaining != null || status.tokens.limit != null)
          ? `Tokens ${metricValue(status.tokens)}` : null,
      ].filter(Boolean);
      for (const [label, metric] of [
        ['Project tokens', status.project_tokens],
        ['Input tokens', status.input_tokens],
        ['Output tokens', status.output_tokens],
        ['Priority input tokens', status.priority_input_tokens],
        ['Priority output tokens', status.priority_output_tokens],
      ]) {
        if (metric && (metric.remaining != null || metric.limit != null)) {
          dimensions.push(`${label} ${metricValue(metric)}`);
        }
      }
      if (status.workspace_id) dimensions.push(`Workspace ${status.workspace_id}`);
      return dimensions.length
        ? dimensions.join(' · ')
        : '— / —';
    };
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
      const deadlines = [];
      const reset = deadline(status.reset_at, now);
      if (reset) deadlines.push(`reset ${reset}`);
      for (const [label, metric] of [
        ['requests', status.requests],
        ['tokens', status.tokens],
        ['project tokens', status.project_tokens],
        ['input tokens', status.input_tokens],
        ['output tokens', status.output_tokens],
        ['priority input tokens', status.priority_input_tokens],
        ['priority output tokens', status.priority_output_tokens],
      ]) {
        const metricReset = metric && deadline(metric.reset_at, now);
        if (metricReset) deadlines.push(`${label} reset ${metricReset}`);
      }
      const retry = deadline(status.retry_after_at, now);
      if (retry) deadlines.push(`retry ${retry}`);
      const tier = escapeHtml(provider.tier || 'unknown');
      const name = account?.name || provider.name || 'Unnamed provider';
      const kind = account ? `Account · ${provider.name || 'Unnamed provider'}` : `Provider lane · ${tier} · priority ${Number(provider.priority || 0)}`;
      const accountState = account ? { ...state, label: state.label === 'Enabled' ? 'Available' : state.label } : state;
      const observed = reported(source) ? new Date(status.updated_at).toLocaleString() : 'No snapshot';
      const freshness = status.stale === true
        ? '<small class="quota-stale">STALE · IGNORED FOR QUOTA ROUTING</small>'
        : '';
      return `<tr><td><strong>${escapeHtml(name)}</strong><small>${escapeHtml(kind)}</small></td><td><span class="quota-state ${state.className}">${escapeHtml(accountState.label)}</span></td><td class="quota-number">${escapeHtml(quotaSummary(status))}</td><td>${deadlines.length ? escapeHtml(deadlines.join(' · ')) : 'Not reported'}</td><td>${escapeHtml(observed)}${freshness}</td></tr>`;
    });
    return { providerCount: lanes.length, reportedCount, cooldownCount, rows };
  }

  root.DRouterQuotaDashboard = Object.freeze({ buildDashboard });
})(typeof window === 'undefined' ? globalThis : window);
